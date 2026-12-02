//! Ambient occlusion and thickness traced on the GPU (ADR-0028): a compute shader casting each
//! texel's rays through the mesh's bounding volume hierarchy, with nothing to shade, only hits to
//! count. A [`Job`] comes from `mishmesh_runtime::occlusion`, which also traces on the CPU when
//! the GPU can't. Texels go in passes of a few million rays, so progress shows and the GPU never
//! runs one dispatch long enough for the system to reset it.

use std::future::Future;
use std::pin::pin;
use std::task::{Context, Poll, Waker};

use mishmesh_runtime::occlusion::{Job, Kind};
use mishmesh_runtime::progress::Progress;
use wgpu::util::DeviceExt;

/// Rays per pass.
const RAYS: u64 = 1 << 22;

/// Traces bakes on the application's GPU device from any thread.
#[derive(Clone)]
pub struct Tracer {
    pub(crate) device: wgpu::Device,
    pub(crate) queue: wgpu::Queue,
}

impl Tracer {
    /// Every texel's value, as [`Job::trace`] gives them; `None` if cancelled, an error if the
    /// GPU failed (the caller traces on the CPU then). Counts texels.
    pub fn trace(&self, job: &Job, progress: &Progress) -> Result<Option<Vec<f32>>, String> {
        let (nodes, corners) = job.bvh.packed();
        if nodes.is_empty() || job.texels.is_empty() {
            // Nothing to hit: the CPU has it at once.
            return Ok(job.trace(progress));
        }
        progress.start(job.texels.len() as u64);
        let device = &self.device;
        let scope = device.push_error_scope(wgpu::ErrorFilter::Validation);
        let memory = device.push_error_scope(wgpu::ErrorFilter::OutOfMemory);
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("occlusion"),
            source: wgpu::ShaderSource::Wgsl(include_str!("occlusion.wgsl").into()),
        });
        let pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("occlusion"),
            layout: None,
            module: &module,
            entry_point: Some("main"),
            compilation_options: Default::default(),
            cache: None,
        });
        let storage = |label: &str, contents: &[u8]| {
            device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some(label),
                contents,
                usage: wgpu::BufferUsages::STORAGE,
            })
        };
        let node_buffer = storage("occlusion nodes", bytemuck::cast_slice(&nodes));
        let corner_buffer = storage("occlusion triangles", bytemuck::cast_slice(&corners));
        let per_pass = (RAYS / u64::from(job.samples.max(1))).clamp(256, 1 << 18) as usize;
        let per_pass = per_pass.min(job.texels.len());
        let buffer = |label: &str, size: usize, usage: wgpu::BufferUsages| {
            device.create_buffer(&wgpu::BufferDescriptor {
                label: Some(label),
                size: size as u64,
                usage,
                mapped_at_creation: false,
            })
        };
        let params = buffer(
            "occlusion params",
            32,
            wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        );
        let texels = buffer(
            "occlusion texels",
            per_pass * 32,
            wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
        );
        let values = buffer(
            "occlusion values",
            per_pass * 4,
            wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC,
        );
        let readback = buffer(
            "occlusion readback",
            per_pass * 4,
            wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
        );
        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("occlusion"),
            layout: &pipeline.get_bind_group_layout(0),
            entries: &[
                (0, &params),
                (1, &node_buffer),
                (2, &corner_buffer),
                (3, &texels),
                (4, &values),
            ]
            .map(|(binding, buffer)| wgpu::BindGroupEntry {
                binding,
                resource: buffer.as_entire_binding(),
            }),
        });

        let mut out = Vec::with_capacity(job.texels.len());
        for chunk in job.texels.chunks(per_pass) {
            if progress.cancelled() {
                return Ok(None);
            }
            let data: Vec<[f32; 8]> = chunk
                .iter()
                .map(|t| {
                    let [x, y, z] = t.origin;
                    let [a, b, c] = t.axis;
                    [x, y, z, t.turn, a, b, c, 0.0]
                })
                .collect();
            self.queue
                .write_buffer(&texels, 0, bytemuck::cast_slice(&data));
            let kind = match job.kind {
                Kind::Occlusion => 0,
                Kind::Thickness => 1,
            };
            let words: [u32; 8] = [
                chunk.len() as u32,
                job.samples,
                kind,
                0,
                job.distance.to_bits(),
                job.bias.to_bits(),
                0,
                0,
            ];
            self.queue
                .write_buffer(&params, 0, bytemuck::cast_slice(&words));
            let mut encoder = device.create_command_encoder(&Default::default());
            {
                let mut pass = encoder.begin_compute_pass(&Default::default());
                pass.set_pipeline(&pipeline);
                pass.set_bind_group(0, &bind_group, &[]);
                pass.dispatch_workgroups(chunk.len().div_ceil(64) as u32, 1, 1);
            }
            let bytes = (chunk.len() * 4) as u64;
            encoder.copy_buffer_to_buffer(&values, 0, &readback, 0, bytes);
            self.queue.submit([encoder.finish()]);
            let slice = readback.slice(..bytes);
            slice.map_async(wgpu::MapMode::Read, |_| {});
            device
                .poll(wgpu::PollType::wait_indefinitely())
                .map_err(|e| format!("the GPU stopped: {e}"))?;
            {
                let mapped = slice
                    .get_mapped_range()
                    .map_err(|e| format!("the GPU's results can't be read: {e:?}"))?;
                out.extend_from_slice(bytemuck::cast_slice::<u8, f32>(&mapped));
            }
            readback.unmap();
            progress.advance(chunk.len() as u64);
        }
        for scope in [memory.pop(), scope.pop()] {
            if let Poll::Ready(Some(error)) =
                pin!(scope).poll(&mut Context::from_waker(Waker::noop()))
            {
                return Err(error.to_string());
            }
        }
        Ok(Some(out))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Gpu;
    use mishmesh_runtime::{Document, pack};
    use mishmesh_store::Read;

    fn job(kind: &str) -> Job {
        let path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../gltf/tests/samples/CesiumMilkTruck/CesiumMilkTruck.glb"
        );
        let mut document =
            Document::open(&std::fs::read(path).unwrap(), &mut |_| Err(String::new())).unwrap();
        let mesh = document
            .store()
            .rows::<mishmesh_document::Mesh>()
            .next()
            .unwrap();
        let args = serde_json::json!({
            "mesh": pack(mesh).to_string(), "kind": kind, "size": 48, "samples": 32,
        });
        document.with_scratch(|tx| Job::prepare(tx, &args)).unwrap()
    }

    #[test]
    fn the_shader_is_valid_wgsl() {
        let source = include_str!("occlusion.wgsl");
        let module = naga::front::wgsl::parse_str(source)
            .unwrap_or_else(|e| panic!("{}", e.emit_to_string(source)));
        naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::default(),
        )
        .validate(&module)
        .unwrap_or_else(|e| panic!("{e:?}"));
    }

    #[test]
    fn the_gpu_bakes_as_the_cpu_does() {
        let Ok(gpu) =
            pollster::block_on(Gpu::new()).inspect_err(|error| eprintln!("skipping: {error}"))
        else {
            return;
        };
        for kind in ["occlusion", "thickness"] {
            let job = job(kind);
            let progress = Progress::new();
            let on_gpu = gpu.tracer().trace(&job, &progress).unwrap().unwrap();
            assert_eq!(progress.fraction(), 1.0);
            let on_cpu = job.trace(&Progress::new()).unwrap();
            assert_eq!(on_gpu.len(), on_cpu.len());
            // Floating point differs a little between them, so a ray may graze differently.
            let far = on_gpu
                .iter()
                .zip(&on_cpu)
                .filter(|(a, b)| (*a - *b).abs() > 1.0 / 16.0)
                .count();
            assert!(
                far * 100 <= on_cpu.len(),
                "{kind}: {far} of {}",
                on_cpu.len()
            );
            if kind == "occlusion" {
                // A truck has nooks: not everything sees the open sky.
                assert!(on_gpu.iter().any(|&v| v < 0.75));
            }
        }
    }

    #[test]
    fn cancelling_stops_the_bake() {
        let Ok(gpu) = pollster::block_on(Gpu::new()) else {
            return;
        };
        let progress = Progress::new();
        progress.cancel();
        assert_eq!(gpu.tracer().trace(&job("occlusion"), &progress), Ok(None));
    }
}
