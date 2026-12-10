//! Image-based lighting: the environment that lights every material, precomputed on the GPU
//! once per device (see `environment.wgsl`).
//!
//! The default environment is a procedural studio (no asset to ship); an equirectangular HDR
//! image (`.hdr`, `.exr`) can replace it, feeding the same passes through the radiance cube.
//! That cube, at the image's own resolution, is also what a viewport shows as its background.

use bytemuck::cast_slice;
use wgpu::util::DeviceExt;

const FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba16Float;
/// The radiance cube's faces for the studio, which is smooth.
const SOURCE_SIZE: u32 = 256;
/// The largest radiance cube faces an image gets: a quarter of a 4096-texel-wide image, its
/// sharpness as a background.
const MAX_SOURCE_SIZE: u32 = 1024;
const IRRADIANCE_SIZE: u32 = 32;
const SPECULAR_SIZE: u32 = 128;
/// The sheen lobe is wide, so its cube needs fewer texels.
const SHEEN_SIZE: u32 = 64;
/// Prefiltered roughness levels: mip `m` holds roughness `m / (SPECULAR_LEVELS - 1)`.
pub(crate) const SPECULAR_LEVELS: u32 = 6;
const LUT_SIZE: u32 = 128;
const WORKGROUP: u32 = 8;

/// The precomputed lighting the PBR shader samples.
pub(crate) struct Environment {
    /// The radiance itself, mipmapped, for drawing behind the scene.
    pub background: wgpu::TextureView,
    /// Radiance prefiltered for increasing roughness down the mip chain.
    pub specular: wgpu::TextureView,
    /// Cosine-weighted average radiance (irradiance / π) per normal.
    pub irradiance: wgpu::TextureView,
    /// Radiance prefiltered with the Charlie sheen lobe for increasing sheen roughness down the
    /// mip chain (`KHR_materials_sheen`).
    pub sheen: wgpu::TextureView,
    /// Split-sum scale and bias on F0 (red, green) and the sheen's directional albedo (blue), by
    /// N·V (u) and roughness (v).
    pub brdf_lut: wgpu::TextureView,
    /// Trilinear, clamped.
    pub sampler: wgpu::Sampler,
    /// The textures behind `irradiance` and `brdf_lut`, for tests to read back.
    #[cfg_attr(not(test), allow(dead_code))]
    irradiance_texture: wgpu::Texture,
    #[cfg_attr(not(test), allow(dead_code))]
    lut_texture: wgpu::Texture,
}

impl Environment {
    /// The default studio environment.
    pub fn studio(device: &wgpu::Device, queue: &wgpu::Queue) -> Self {
        Self::build(device, queue, None)
    }

    /// The environment of an equirectangular image, `width` × `height` linear RGBA floats.
    pub fn equirect(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        width: u32,
        height: u32,
        rgba: &[f32],
    ) -> Self {
        Self::build(device, queue, Some((width, height, rgba)))
    }

    fn build(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        picture: Option<(u32, u32, &[f32])>,
    ) -> Self {
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("environment"),
            source: wgpu::ShaderSource::Wgsl(
                concat!(include_str!("brdf.wgsl"), include_str!("environment.wgsl")).into(),
            ),
        });
        let pipeline = |entry: &str| {
            device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some(entry),
                layout: None,
                module: &module,
                entry_point: Some(entry),
                compilation_options: Default::default(),
                cache: None,
            })
        };
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("environment"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::MipmapFilterMode::Linear,
            ..Default::default()
        });
        // An image's cube has about as many texels as the image (a quarter of its width per
        // face), so it stays sharp as a background.
        let source_size = picture.map_or(SOURCE_SIZE, |(width, _, _)| {
            (width / 4)
                .next_power_of_two()
                .clamp(SOURCE_SIZE, MAX_SOURCE_SIZE)
        });
        let source_levels = crate::mipmap::level_count(source_size, source_size);
        let source = cube(device, "environment source", source_size, source_levels);
        let irradiance = cube(device, "irradiance", IRRADIANCE_SIZE, 1);
        let specular = cube(device, "specular", SPECULAR_SIZE, SPECULAR_LEVELS);
        let sheen = cube(device, "sheen", SHEEN_SIZE, SPECULAR_LEVELS);
        let lut = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("brdf lut"),
            size: wgpu::Extent3d {
                width: LUT_SIZE,
                height: LUT_SIZE,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: FORMAT,
            usage: wgpu::TextureUsages::STORAGE_BINDING
                | wgpu::TextureUsages::TEXTURE_BINDING
                | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let source_cube = cube_view(&source);

        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("environment"),
        });
        let mut run = |pipeline: &wgpu::ComputePipeline,
                       entries: &[(u32, wgpu::BindingResource)],
                       size: u32,
                       layers: u32| {
            let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: None,
                layout: &pipeline.get_bind_group_layout(0),
                entries: &entries
                    .iter()
                    .map(|(binding, resource)| wgpu::BindGroupEntry {
                        binding: *binding,
                        resource: resource.clone(),
                    })
                    .collect::<Vec<_>>(),
            });
            let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor::default());
            pass.set_pipeline(pipeline);
            pass.set_bind_group(0, &bind_group, &[]);
            let groups = size.div_ceil(WORKGROUP);
            pass.dispatch_workgroups(groups, groups, layers);
        };

        match picture {
            None => run(
                &pipeline("sky"),
                &[(
                    0,
                    wgpu::BindingResource::TextureView(&level_view(&source, 0)),
                )],
                source_size,
                6,
            ),
            Some((width, height, rgba)) => {
                let size = wgpu::Extent3d {
                    width,
                    height,
                    depth_or_array_layers: 1,
                };
                let image = device.create_texture(&wgpu::TextureDescriptor {
                    label: Some("environment image"),
                    size,
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format: wgpu::TextureFormat::Rgba32Float,
                    usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                    view_formats: &[],
                });
                queue.write_texture(
                    wgpu::TexelCopyTextureInfo {
                        texture: &image,
                        mip_level: 0,
                        origin: wgpu::Origin3d::ZERO,
                        aspect: wgpu::TextureAspect::All,
                    },
                    cast_slice(rgba),
                    wgpu::TexelCopyBufferLayout {
                        offset: 0,
                        bytes_per_row: Some(width * 16),
                        rows_per_image: Some(height),
                    },
                    size,
                );
                let view = image.create_view(&wgpu::TextureViewDescriptor::default());
                run(
                    &pipeline("from_equirect"),
                    &[
                        (11, wgpu::BindingResource::TextureView(&view)),
                        (
                            13,
                            wgpu::BindingResource::TextureView(&level_view(&source, 0)),
                        ),
                    ],
                    source_size,
                    6,
                );
            }
        }
        let downsample = pipeline("downsample");
        for level in 1..source_levels {
            run(
                &downsample,
                &[
                    (
                        1,
                        wgpu::BindingResource::TextureView(&level_view(&source, level - 1)),
                    ),
                    (
                        2,
                        wgpu::BindingResource::TextureView(&level_view(&source, level)),
                    ),
                ],
                (source_size >> level).max(1),
                6,
            );
        }
        let irradiance_pass = pipeline("irradiance");
        run(
            &irradiance_pass,
            &[
                (3, wgpu::BindingResource::TextureView(&source_cube)),
                (4, wgpu::BindingResource::Sampler(&sampler)),
                (
                    5,
                    wgpu::BindingResource::TextureView(&level_view(&irradiance, 0)),
                ),
            ],
            IRRADIANCE_SIZE,
            6,
        );
        let prefilter = pipeline("prefilter");
        // GGX (0) into the specular cube, Charlie (1) into the sheen cube.
        for (target, size, lobe) in [(&specular, SPECULAR_SIZE, 0.0), (&sheen, SHEEN_SIZE, 1.0)] {
            for level in 0..SPECULAR_LEVELS {
                let roughness = level as f32 / (SPECULAR_LEVELS - 1) as f32;
                let parameters = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                    label: Some("prefilter roughness"),
                    contents: cast_slice(&[roughness, lobe, 0.0, 0.0]),
                    usage: wgpu::BufferUsages::UNIFORM,
                });
                run(
                    &prefilter,
                    &[
                        (6, wgpu::BindingResource::TextureView(&source_cube)),
                        (7, wgpu::BindingResource::Sampler(&sampler)),
                        (
                            8,
                            wgpu::BindingResource::TextureView(&level_view(target, level)),
                        ),
                        (9, parameters.as_entire_binding()),
                    ],
                    (size >> level).max(1),
                    6,
                );
            }
        }
        let lut_view = lut.create_view(&wgpu::TextureViewDescriptor::default());
        run(
            &pipeline("brdf_lut"),
            &[(10, wgpu::BindingResource::TextureView(&lut_view))],
            LUT_SIZE,
            1,
        );
        queue.submit([encoder.finish()]);

        Self {
            background: source_cube.clone(),
            specular: cube_view(&specular),
            sheen: cube_view(&sheen),
            irradiance: cube_view(&irradiance),
            brdf_lut: lut_view,
            sampler,
            irradiance_texture: irradiance,
            lut_texture: lut,
        }
    }
}

fn cube(device: &wgpu::Device, label: &str, size: u32, levels: u32) -> wgpu::Texture {
    device.create_texture(&wgpu::TextureDescriptor {
        label: Some(label),
        size: wgpu::Extent3d {
            width: size,
            height: size,
            depth_or_array_layers: 6,
        },
        mip_level_count: levels,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: FORMAT,
        usage: wgpu::TextureUsages::STORAGE_BINDING
            | wgpu::TextureUsages::TEXTURE_BINDING
            | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    })
}

fn cube_view(texture: &wgpu::Texture) -> wgpu::TextureView {
    texture.create_view(&wgpu::TextureViewDescriptor {
        dimension: Some(wgpu::TextureViewDimension::Cube),
        ..Default::default()
    })
}

/// All six faces of one mip level, as an array (for storage writes and texel loads).
fn level_view(texture: &wgpu::Texture, level: u32) -> wgpu::TextureView {
    texture.create_view(&wgpu::TextureViewDescriptor {
        dimension: Some(wgpu::TextureViewDimension::D2Array),
        base_mip_level: level,
        mip_level_count: Some(1),
        ..Default::default()
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Gpu;

    /// Reads one RGBA16F texel of `layer` back as floats.
    fn texel(gpu: &Gpu, texture: &wgpu::Texture, layer: u32, x: u32, y: u32) -> [f32; 4] {
        let buffer = gpu.device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: 256,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut encoder = gpu.device.create_command_encoder(&Default::default());
        encoder.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo {
                texture,
                mip_level: 0,
                origin: wgpu::Origin3d { x, y, z: layer },
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::TexelCopyBufferInfo {
                buffer: &buffer,
                layout: wgpu::TexelCopyBufferLayout::default(),
            },
            wgpu::Extent3d {
                width: 1,
                height: 1,
                depth_or_array_layers: 1,
            },
        );
        gpu.queue.submit([encoder.finish()]);
        buffer
            .slice(..)
            .map_async(wgpu::MapMode::Read, |r| r.unwrap());
        gpu.device
            .poll(wgpu::PollType::wait_indefinitely())
            .unwrap();
        let bytes = buffer.slice(..).get_mapped_range().unwrap();
        let halves: &[u16] = bytemuck::cast_slice(&bytes[..8]);
        [0, 1, 2, 3].map(|i| f16_to_f32(halves[i]))
    }

    fn f16_to_f32(h: u16) -> f32 {
        let sign = if h & 0x8000 != 0 { -1.0 } else { 1.0 };
        let exponent = i32::from((h >> 10) & 0x1f);
        let mantissa = f32::from(h & 0x3ff);
        sign * match exponent {
            0 => mantissa * 2f32.powi(-24),
            31 => f32::INFINITY,
            _ => (1.0 + mantissa / 1024.0) * 2f32.powi(exponent - 15),
        }
    }

    fn gpu() -> Option<Gpu> {
        pollster::block_on(Gpu::new())
            .inspect_err(|error| eprintln!("skipping: {error}"))
            .ok()
    }

    #[test]
    fn the_brdf_table_has_the_known_limits() {
        let Some(gpu) = gpu() else { return };
        let environment = gpu.environment.lock().unwrap();
        let lut = &environment.lut_texture;
        // Smooth, seen head-on: all of F0, no bias.
        let [scale, bias, ..] = texel(&gpu, lut, 0, LUT_SIZE - 1, 0);
        assert!((scale - 1.0).abs() < 0.03 && bias < 0.01, "{scale} {bias}");
        // Grazing: Fresnel takes over, so the bias towards white grows.
        let [_, grazing_bias, ..] = texel(&gpu, lut, 0, 2, 0);
        assert!(grazing_bias > 0.3, "{grazing_bias}");
        // Rough surfaces lose energy to single scattering, never gain it.
        for (x, y) in [
            (10, LUT_SIZE - 1),
            (LUT_SIZE / 2, LUT_SIZE / 2),
            (LUT_SIZE - 1, LUT_SIZE - 1),
        ] {
            let [scale, bias, ..] = texel(&gpu, lut, 0, x, y);
            assert!(
                scale >= 0.0 && bias >= 0.0 && scale + bias <= 1.01,
                "({x}, {y}): {scale} {bias}"
            );
        }
    }

    #[test]
    fn the_sheen_albedo_is_a_fraction_that_grows_towards_grazing() {
        let Some(gpu) = gpu() else { return };
        let environment = gpu.environment.lock().unwrap();
        let lut = &environment.lut_texture;
        let albedo = |x: u32, y: u32| texel(&gpu, lut, 0, x, y)[2];
        for y in [0, LUT_SIZE / 4, LUT_SIZE / 2, LUT_SIZE - 1] {
            let (grazing, head_on) = (albedo(4, y), albedo(LUT_SIZE - 1, y));
            // The smoothest sheen reflects only at grazing angles.
            let lit_head_on = y == 0 || head_on > 0.0;
            assert!(
                lit_head_on && head_on >= 0.0 && head_on < grazing && grazing <= 1.0,
                "roughness row {y}: head-on {head_on}, grazing {grazing}"
            );
        }
    }

    #[test]
    fn the_studio_is_lit_from_above() {
        let Some(gpu) = gpu() else { return };
        let environment = gpu.environment.lock().unwrap();
        let irradiance = &environment.irradiance_texture;
        let centre = IRRADIANCE_SIZE / 2;
        let luminance = |[r, g, b, _]: [f32; 4]| 0.2126 * r + 0.7152 * g + 0.0722 * b;
        // Faces +Y (2) and -Y (3).
        let up = luminance(texel(&gpu, irradiance, 2, centre, centre));
        let down = luminance(texel(&gpu, irradiance, 3, centre, centre));
        assert!(up > 2.0 * down && down > 0.0, "up {up}, down {down}");
        assert!(up.is_finite() && up < 4.0, "plausible studio levels: {up}");
    }
}
