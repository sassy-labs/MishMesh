//! A timing harness for gizmo drags: `cargo test -p mishmesh-viewport --release profile -- --ignored --nocapture`.

use crate::input::Controller;
use crate::renderer::{Overlays, Renderer};
use crate::{Button, Gpu, Modifiers};
use glam::Vec2;
use mishmesh_document::Node;
use mishmesh_runtime::{Document, SelectMode};
use mishmesh_store::Read;
use std::time::{Duration, Instant};

#[test]
#[ignore = "timing harness"]
fn profile_gizmo_drag() {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../gltf/tests/samples/Duck/Duck.glb"
    );
    let bytes = std::fs::read(path).unwrap();
    let mut document = Document::open(&bytes, &mut |_| Err(String::new())).unwrap();
    let mesh_node = document
        .store()
        .rows::<Node>()
        .find(|&n| document.store().get(Node::MESH, n).unwrap().is_some())
        .unwrap();
    document.select(&[mesh_node], SelectMode::Replace);
    document.update();

    let gpu = pollster::block_on(Gpu::new()).unwrap();
    let format = wgpu::TextureFormat::Bgra8UnormSrgb;
    let (w, h) = (1958, 1600);
    let size = Vec2::new(w as f32, h as f32);
    let mut renderer = Renderer::new(std::sync::Arc::clone(&gpu.resources), format);
    let texture = gpu.device.create_texture(&wgpu::TextureDescriptor {
        label: None,
        size: wgpu::Extent3d {
            width: w,
            height: h,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
        view_formats: &[],
    });
    let view = texture.create_view(&Default::default());

    let mut controller = Controller::default();
    let (min, max) = crate::scene::bounds(document.store()).unwrap();
    controller.camera.frame(min, max);
    let gizmo = controller.gizmo(&document, size).unwrap();
    let start = crate::gizmo::View::new(&controller.camera, size)
        .project(gizmo.origin)
        .unwrap();
    println!("gizmo centre at {start}");
    let none = Modifiers::default();
    assert!(controller.pointer_down(&mut document, size, start, Button::Left, none));

    let (mut edit, mut update, mut draw, mut gpu_wait) = Default::default();
    let frames = 200;
    for i in 0..frames {
        let pixel = start + Vec2::new(i as f32, 0.5 * i as f32);
        let t = Instant::now();
        controller.pointer_move(&mut document, size, pixel);
        edit += t.elapsed();
        let t = Instant::now();
        document.update();
        update += t.elapsed();
        let t = Instant::now();
        let overlay = controller
            .gizmo(&document, size)
            .unwrap()
            .geometry(controller.hot);
        renderer.draw(
            document.store(),
            &controller.camera,
            &view,
            (w, h),
            &Overlays {
                selection: &document.selection(),
                gizmo: &overlay,
                screen: &[],
                grid: true,
                edit: None,
                ..Overlays::default()
            },
        );
        draw += t.elapsed();
        let t = Instant::now();
        gpu.device
            .poll(wgpu::PollType::wait_indefinitely())
            .unwrap();
        gpu_wait += t.elapsed();
    }
    controller.pointer_up(&mut document, size, Button::Left);
    let per = |d: Duration| d / frames;
    println!(
        "per move: edit {:?}, update {:?}, draw (CPU) {:?}, GPU wait {:?}",
        per(edit),
        per(update),
        per(draw),
        per(gpu_wait)
    );
}

/// Renders the selected Duck with each gizmo mode to PNGs, for eyeballing the gizmos:
/// `cargo test -p mishmesh-viewport gizmo_screenshots -- --ignored`, with `GIZMO_SHOTS` naming
/// the output directory.
#[test]
#[ignore = "writes images"]
fn gizmo_screenshots() {
    use crate::GizmoMode;
    let out = std::path::PathBuf::from(std::env::var("GIZMO_SHOTS").expect("GIZMO_SHOTS is set"));
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../gltf/tests/samples/Duck/Duck.glb"
    );
    let mut document =
        Document::open(&std::fs::read(path).unwrap(), &mut |_| Err(String::new())).unwrap();
    let mesh_node = document
        .store()
        .rows::<Node>()
        .find(|&n| document.store().get(Node::MESH, n).unwrap().is_some())
        .unwrap();
    document.select(&[mesh_node], SelectMode::Replace);

    let gpu = pollster::block_on(Gpu::new()).unwrap();
    let (w, h) = (900, 700);
    let size = Vec2::new(w as f32, h as f32);
    let mut controller = Controller::default();
    let (min, max) = crate::scene::bounds(document.store()).unwrap();
    controller.camera.frame(min, max);
    controller.camera.yaw += 0.6;
    controller.camera.pitch += 0.3;
    for (mode, name) in [
        (GizmoMode::Translate, "move"),
        (GizmoMode::Rotate, "rotate"),
        (GizmoMode::Scale, "scale"),
    ] {
        controller.set_mode(mode);
        let gizmo = controller.gizmo(&document, size).unwrap();
        let overlay = gizmo.geometry(Some(crate::GizmoHandle::Axis(1)));
        let pixels = gpu.render_image_with(
            document.store(),
            &controller.camera,
            w,
            h,
            &Overlays {
                selection: &document.selection(),
                gizmo: &overlay,
                screen: &[],
                grid: true,
                edit: None,
                ..Overlays::default()
            },
        );
        image::RgbaImage::from_raw(w, h, pixels)
            .unwrap()
            .save(out.join(format!("gizmo-{name}.png")))
            .unwrap();
    }
}

/// Renders the Duck in edit mode (points with a few selected, then faces) to PNGs, for
/// eyeballing the edit overlay: `cargo test -p mishmesh-viewport edit_screenshots -- --ignored`,
/// with `GIZMO_SHOTS` naming the output directory.
#[test]
#[ignore = "writes images"]
fn edit_screenshots() {
    use mishmesh_mesh::polygon::SelectOp;
    use serde_json::json;
    let out = std::path::PathBuf::from(std::env::var("GIZMO_SHOTS").expect("GIZMO_SHOTS is set"));
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../gltf/tests/samples/Duck/Duck.glb"
    );
    let mut document =
        Document::open(&std::fs::read(path).unwrap(), &mut |_| Err(String::new())).unwrap();
    let mesh_node = document
        .store()
        .rows::<Node>()
        .find(|&n| document.store().get(Node::MESH, n).unwrap().is_some())
        .unwrap();
    document.select(&[mesh_node], SelectMode::Replace);
    document.run("mesh.edit", &json!({})).unwrap();
    let form = document.editable().unwrap().form.clone();
    // The points on the duck's upper half, then the faces of its head.
    let (min, max) = crate::scene::bounds(document.store()).unwrap();
    let local_top = form
        .points()
        .map(|p| form.position(p)[1])
        .fold(f32::MIN, f32::max);
    let upper: Vec<u32> = form
        .points()
        .filter(|&p| form.position(p)[1] > local_top * 0.8)
        .collect();
    document.select_elements(&upper, SelectOp::Replace);

    let gpu = pollster::block_on(Gpu::new()).unwrap();
    let (w, h) = (900, 700);
    let size = Vec2::new(w as f32, h as f32);
    let mut controller = Controller::default();
    controller.camera.frame(min, max);
    controller.camera.yaw += 0.6;
    controller.camera.pitch += 0.3;
    for name in ["points", "faces", "inset", "extruded"] {
        if name == "faces" {
            document.run("mesh.select_faces", &json!({})).unwrap();
        }
        if name == "inset" {
            document
                .run("mesh.inset", &json!({ "width": local_top * 0.03 }))
                .unwrap();
        }
        if name == "extruded" {
            // The head pulled up and out.
            document.run("mesh.extrude", &json!({})).unwrap();
            let form = document.editable().unwrap().form.clone();
            let moved: Vec<(u32, [f32; 3])> = form
                .selected_points()
                .into_iter()
                .map(|p| {
                    let [x, y, z] = form.position(p);
                    (p, [x, y + local_top * 0.3, z])
                })
                .collect();
            assert!(document.move_points(&moved));
        }
        let state = document.edit_mode().unwrap();
        let edit = crate::edit::EditOverlay {
            editable: document.editable().unwrap(),
            world: crate::scene::world_matrix(document.store(), state.node),
            domain: state.domain,
        };
        let overlay = controller
            .gizmo(&document, size)
            .map(|g| g.geometry(None))
            .unwrap_or_default();
        let pixels = gpu.render_image_with(
            document.store(),
            &controller.camera,
            w,
            h,
            &Overlays {
                selection: &[],
                gizmo: &overlay,
                screen: &[],
                grid: true,
                edit: Some(&edit),
                ..Overlays::default()
            },
        );
        image::RgbaImage::from_raw(w, h, pixels)
            .unwrap()
            .save(out.join(format!("edit-{name}.png")))
            .unwrap();
    }

    // Loop cut on the body: hover the visible edge nearest the middle of the view, with three
    // cuts, then cut.
    document.run("mesh.select_none", &json!({})).unwrap();
    let state = document.edit_mode().unwrap();
    let world = crate::scene::world_matrix(document.store(), state.node);
    let view = crate::gizmo::View::new(&controller.camera, size);
    let form = document.editable().unwrap().form.clone();
    let target = Vec2::new(w as f32 * 0.5, h as f32 * 0.7);
    let mut edges: Vec<(f32, u32, Vec2)> = form
        .edges()
        .filter_map(|e| {
            let [a, b] = form
                .edge_points(e)
                .map(|p| glam::Vec3::from(form.position(p)));
            let pixel = view.project(world.transform_point3((a + b) * 0.5))?;
            Some((pixel.distance(target), e, pixel))
        })
        .collect();
    edges.sort_by(|a, b| a.0.total_cmp(&b.0));
    let (_, _, pixel) = edges
        .into_iter()
        .find(|&(_, e, pixel)| controller.edge_under(&document, size, pixel) == Some(e))
        .unwrap();
    assert!(controller.start_tool(&mut document, size, pixel, "mesh.loop_cut"));
    controller.wheel(&mut document, 2.0);
    for name in ["loop-cut-preview", "loop-cut"] {
        if name == "loop-cut" {
            assert!(controller.confirm(&mut document, size));
        }
        let state = document.edit_mode().unwrap();
        let edit = crate::edit::EditOverlay {
            editable: document.editable().unwrap(),
            world: crate::scene::world_matrix(document.store(), state.node),
            domain: state.domain,
        };
        let overlay = controller.tool_overlay(&document, size).unwrap_or_default();
        let pixels = gpu.render_image_with(
            document.store(),
            &controller.camera,
            w,
            h,
            &Overlays {
                selection: &[],
                gizmo: &overlay,
                screen: &[],
                grid: true,
                edit: Some(&edit),
                ..Overlays::default()
            },
        );
        image::RgbaImage::from_raw(w, h, pixels)
            .unwrap()
            .save(out.join(format!("edit-{name}.png")))
            .unwrap();
    }
}

/// Renders animated samples at a few times into one strip per sample, for eyeballing playback:
/// `cargo test -p mishmesh-viewport animation_screenshots -- --ignored`, with `GIZMO_SHOTS` naming
/// the output directory.
#[test]
#[ignore = "writes images"]
fn animation_screenshots() {
    use mishmesh_document::Animation;
    use mishmesh_runtime::pack;
    use serde_json::json;
    let out = std::path::PathBuf::from(std::env::var("GIZMO_SHOTS").expect("GIZMO_SHOTS is set"));
    let gpu = pollster::block_on(Gpu::new()).unwrap();
    let (w, h) = (360, 300);
    for sample in ["BoxAnimated", "CesiumMan", "AnimatedMorphCube"] {
        let dir = std::path::PathBuf::from(format!(
            "{}/../gltf/tests/samples/{sample}",
            env!("CARGO_MANIFEST_DIR")
        ));
        let mut document =
            mishmesh_runtime::files::open(&dir.join(format!("{sample}.glb"))).unwrap();
        let animation = document.store().rows::<Animation>().next().unwrap();
        let length = mishmesh_runtime::anim::duration(document.store(), animation);
        document
            .run(
                "playback.set_animation",
                &json!({ "animation": pack(animation).to_string() }),
            )
            .unwrap();
        let mut controller = Controller::default();
        let (min, max) = crate::scene::bounds(document.store()).unwrap();
        controller.camera.frame(min, max);
        controller.camera.yaw += 0.6;
        controller.camera.pitch += 0.3;
        // Room for what moves beyond the rest pose's bounds.
        controller.camera.distance *= 2.0;
        let frames = 4u32;
        let mut strip = image::RgbaImage::new(w * frames, h);
        for i in 0..frames {
            let time = length * i as f32 / frames as f32;
            document
                .run("playback.set_time", &json!({ "time": time }))
                .unwrap();
            document.update();
            let pixels = gpu.render_image_with(
                document.store(),
                &controller.camera,
                w,
                h,
                &Overlays {
                    selection: &[],
                    gizmo: &[],
                    screen: &[],
                    grid: true,
                    edit: None,
                    ..Overlays::default()
                },
            );
            let frame = image::RgbaImage::from_raw(w, h, pixels).unwrap();
            image::imageops::overlay(&mut strip, &frame, i64::from(i * w), 0);
        }
        strip
            .save(out.join(format!("animation-{sample}.png")))
            .unwrap();
    }
}
