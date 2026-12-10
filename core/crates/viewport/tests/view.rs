//! A viewport's own drawings, rendered offscreen: the navigation cube, the scene's cameras, the
//! camera preview, looking through a camera and orthographic views. Skipped (with a note) on
//! machines without a GPU. The frames are saved under the target's tmp folder to look at.

use std::path::{Path, PathBuf};

use mishmesh_runtime::{Document, SelectMode};
use mishmesh_store::Read;
use mishmesh_viewport::{AxisView, Gpu};

const WIDTH: u32 = 640;
const HEIGHT: u32 = 400;
const BACKGROUND: [u8; 4] = [38, 38, 41, 255];

fn gpu() -> Option<Gpu> {
    match pollster::block_on(Gpu::new()) {
        Ok(gpu) => Some(gpu),
        Err(error) => {
            eprintln!("skipping: {error}");
            None
        }
    }
}

/// The Duck sample: a mesh and a camera looking at it (node 1).
fn duck() -> Document {
    let file = Path::new(env!("CARGO_MANIFEST_DIR")).join("../gltf/tests/samples/Duck/Duck.glb");
    let bytes = std::fs::read(file).expect("the Duck sample");
    Document::open(&bytes, &mut |_| Err(String::new())).unwrap()
}

fn camera_node(document: &Document) -> mishmesh_store::Handle<mishmesh_document::Node> {
    *mishmesh_viewport::scene_camera_nodes(document.store())
        .first()
        .expect("a camera")
}

fn save(name: &str, pixels: &[u8]) {
    let out = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("views");
    std::fs::create_dir_all(&out).unwrap();
    image::save_buffer(
        out.join(name),
        pixels,
        WIDTH,
        HEIGHT,
        image::ColorType::Rgba8,
    )
    .unwrap();
}

fn pixel(image: &[u8], x: u32, y: u32) -> [u8; 4] {
    let at = ((y * WIDTH + x) * 4) as usize;
    image[at..at + 4].try_into().unwrap()
}

/// How many pixels in the box differ from the background.
fn drawn(image: &[u8], (x0, y0): (u32, u32), (x1, y1): (u32, u32)) -> usize {
    (y0..y1)
        .flat_map(|y| (x0..x1).map(move |x| (x, y)))
        .filter(|&(x, y)| pixel(image, x, y) != BACKGROUND)
        .count()
}

#[test]
fn the_navigation_cube_sits_top_right_and_turns_the_view() {
    let Some(gpu) = gpu() else { return };
    let mut document = duck();
    let mut viewport = gpu.create_offscreen_viewport(WIDTH, HEIGHT);
    viewport.set_grid_visible(false);
    viewport.frame_scene(document.store());
    let frame = viewport.render_offscreen(&document);
    save("cube.png", &frame);
    assert!(
        drawn(&frame, (WIDTH - 110, 0), (WIDTH, 110)) > 1500,
        "the cube is drawn"
    );
    assert_eq!(
        drawn(&frame, (0, 0), (60, 60)),
        0,
        "nothing in the top left"
    );

    // A click on the cube's middle looks at the face there: from the default view, not an axis.
    assert_eq!(viewport.axis_view(), None);
    let (x, y) = (WIDTH as f32 - 14.0 - 21.0 * 2.14, 14.0 + 21.0 * 2.14);
    viewport.pointer_down(
        &mut document,
        x,
        y,
        mishmesh_viewport::Button::Left,
        Default::default(),
    );
    viewport.pointer_up(&mut document, mishmesh_viewport::Button::Left);
    assert!(viewport.animating());
    for _ in 0..30 {
        viewport.render_offscreen(&document);
    }
    assert!(!viewport.animating());
    assert!(viewport.axis_view().is_some(), "turned to an axis view");
}

#[test]
fn a_selected_camera_shows_its_preview_and_can_be_looked_through() {
    let Some(gpu) = gpu() else { return };
    let mut document = duck();
    let camera = camera_node(&document);
    let mut viewport = gpu.create_offscreen_viewport(WIDTH, HEIGHT);
    viewport.frame_scene(document.store());
    let before = viewport.render_offscreen(&document);
    document.select(&[camera], SelectMode::Replace);
    let frame = viewport.render_offscreen(&document);
    save("preview.png", &frame);
    // The preview's bottom right corner shows the duck's yellow, where before there was none.
    let yellow = |image: &[u8]| {
        (WIDTH * 2 / 3..WIDTH - 12)
            .flat_map(|x| (HEIGHT * 2 / 3..HEIGHT - 12).map(move |y| (x, y)))
            .filter(|&(x, y)| {
                let [r, g, b, _] = pixel(image, x, y);
                r > 120 && g > 90 && b < 60
            })
            .count()
    };
    assert!(
        yellow(&frame) > yellow(&before) + 200,
        "the duck in the preview"
    );

    // Pinned, it stays when the selection goes.
    viewport.pin_camera(Some(camera));
    document.select(&[], SelectMode::Replace);
    let pinned = viewport.render_offscreen(&document);
    assert!(yellow(&pinned) > yellow(&before) + 200);

    // Folded, only its title bar shows; the chevron in the title bar unfolds it again.
    viewport.set_preview_collapsed(true);
    let folded = viewport.render_offscreen(&document);
    save("preview-folded.png", &folded);
    assert!(
        yellow(&folded) < yellow(&before) + 20,
        "no picture while folded"
    );
    let (x, y) = (WIDTH as f32 - 12.0 - 30.0, HEIGHT as f32 - 12.0 - 10.0);
    viewport.pointer_down(
        &mut document,
        x,
        y,
        mishmesh_viewport::Button::Left,
        Default::default(),
    );
    viewport.pointer_up(&mut document, mishmesh_viewport::Button::Left);
    assert!(!viewport.preview_collapsed(), "the chevron unfolds it");

    // From further out, the camera's drawing shows, highlighted while selected, and a click on
    // its lines selects it.
    document.select(&[camera], SelectMode::Replace);
    let mut wide = *viewport.camera();
    wide.distance = 22.0;
    wide.target = glam::Vec3::new(1.5, 1.5, -1.5);
    viewport.set_camera(wide);
    let drawing = viewport.render_offscreen(&document);
    save("camera-drawing.png", &drawing);
    document.select(&[], SelectMode::Replace);

    // Looking through it: the preview goes (the view is the camera's) and the frame shows.
    viewport.look_through(Some(camera));
    let through = viewport.render_offscreen(&document);
    save("through.png", &through);
    assert_eq!(viewport.looking_through(), Some(camera));
    // The camera is 3:2 and the view 16:10, so its frame leaves dimmed bands at the sides.
    let band = pixel(&through, 4, HEIGHT / 2);
    assert!(
        band[0] < BACKGROUND[0],
        "dimmed outside the frame: {band:?}"
    );
    // Navigating leaves the camera.
    viewport.wheel(&mut document, 1.0);
    assert_eq!(viewport.looking_through(), None);
}

#[test]
fn the_view_label_sits_top_left_and_the_active_view_is_outlined() {
    let Some(gpu) = gpu() else { return };
    let mut document = duck();
    let mut viewport = gpu.create_offscreen_viewport(WIDTH, HEIGHT);
    viewport.set_grid_visible(false);
    viewport.frame_scene(document.store());
    assert!(!viewport.view_label_at(20.0, 16.0), "no label until named");
    assert!(viewport.set_view_label("User Perspective"));
    viewport.set_highlight(Some([0.0, 0.48, 1.0]));
    let frame = viewport.render_offscreen(&document);
    save("label.png", &frame);
    assert!(drawn(&frame, (8, 8), (150, 24)) > 200, "the label is drawn");
    assert!(viewport.view_label_at(20.0, 16.0));
    assert!(!viewport.view_label_at(300.0, 200.0));
    let (x, y) = viewport.view_label_anchor();
    assert!(x < 10.0 && y > 20.0 && y < 30.0, "{x} {y}");
    // The outline runs along every edge.
    let [r, g, b, _] = pixel(&frame, WIDTH / 2, HEIGHT - 1);
    assert!(b > 200 && r < 60 && g > 100, "outlined: {r} {g} {b}");
    // Hovering lights the label.
    assert!(viewport.pointer_move(&mut document, 20.0, 16.0));
    let hot = viewport.render_offscreen(&document);
    assert_ne!(pixel(&hot, 10, 16), pixel(&frame, 10, 16));
    assert!(viewport.pointer_leave());

    // The bottom panel's button, in the bottom right corner while the panel is hidden.
    assert!(!viewport.corner_button_at(WIDTH as f32 - 15.0, HEIGHT as f32 - 15.0));
    assert!(viewport.set_corner_button(true));
    let cornered = viewport.render_offscreen(&document);
    save("corner.png", &cornered);
    assert!(viewport.corner_button_at(WIDTH as f32 - 15.0, HEIGHT as f32 - 15.0));
    assert!(
        drawn(
            &cornered,
            (WIDTH - 32, HEIGHT - 32),
            (WIDTH - 6, HEIGHT - 6)
        ) > 200
    );
}

#[test]
fn frame_selected_fits_the_selection_and_orbit_around_keeps_the_distance() {
    let Some(gpu) = gpu() else { return };
    let mut document = duck();
    let mut viewport = gpu.create_offscreen_viewport(WIDTH, HEIGHT);
    viewport.frame_scene(document.store());
    assert!(!viewport.frame_selection(&document), "nothing selected");
    // The camera alone: a point, so the view only centres it.
    let camera = camera_node(&document);
    document.select(&[camera], SelectMode::Replace);
    let distance = viewport.camera().distance;
    assert!(viewport.center_on_selection(&document));
    assert_eq!(viewport.camera().distance, distance);
    let centre = viewport.camera().target;
    assert!(viewport.frame_selection(&document));
    assert_eq!(viewport.camera().target, centre, "centred on the camera");
    assert_eq!(
        viewport.camera().distance,
        distance,
        "a point isn't zoomed to"
    );
}

#[test]
fn an_hdr_image_lights_the_scene_instead_of_the_studio() {
    let Some(gpu) = gpu() else { return };
    let document = duck();
    let mut viewport = gpu.create_offscreen_viewport(WIDTH, HEIGHT);
    viewport.set_grid_visible(false);
    viewport.frame_scene(document.store());
    let studio = viewport.render_offscreen(&document);
    // A sky of strong red light over a black ground, as a Radiance .hdr.
    let sky = image::Rgb32FImage::from_fn(64, 32, |_, y| {
        if y < 16 {
            image::Rgb([8.0, 0.0, 0.0])
        } else {
            image::Rgb([0.0, 0.0, 0.0])
        }
    });
    let mut hdr = Vec::new();
    image::DynamicImage::ImageRgb32F(sky)
        .write_to(&mut std::io::Cursor::new(&mut hdr), image::ImageFormat::Hdr)
        .unwrap();
    gpu.set_environment(Some(&hdr)).unwrap();
    let red = viewport.render_offscreen(&document);
    save("hdr.png", &red);
    let ratio = |image: &[u8]| {
        let (mut r, mut g) = (0u64, 0u64);
        for pixel in image.chunks(4).filter(|p| p[..3] != BACKGROUND[..3]) {
            r += u64::from(pixel[0]);
            g += u64::from(pixel[1]);
        }
        r as f64 / g.max(1) as f64
    };
    assert!(
        ratio(&red) > ratio(&studio) * 1.2,
        "redder: {} over {}",
        ratio(&red),
        ratio(&studio)
    );
    assert!(gpu.set_environment(Some(b"not an image")).is_err());
    gpu.set_environment(None).unwrap();
}

#[test]
fn the_environment_shows_behind_the_scene_when_asked() {
    let Some(gpu) = gpu() else { return };
    let document = Document::new();
    let mut viewport = gpu.create_offscreen_viewport(WIDTH, HEIGHT);
    viewport.set_grid_visible(false);
    // Looking level, so the sky fills the top of the view and the ground the bottom.
    viewport.view_from(AxisView::Front, false);
    // A red sky over a blue ground, as a Radiance .hdr.
    let sky = image::Rgb32FImage::from_fn(64, 32, |_, y| {
        if y < 16 {
            image::Rgb([0.5, 0.0, 0.0])
        } else {
            image::Rgb([0.0, 0.0, 0.5])
        }
    });
    let mut hdr = Vec::new();
    image::DynamicImage::ImageRgb32F(sky)
        .write_to(&mut std::io::Cursor::new(&mut hdr), image::ImageFormat::Hdr)
        .unwrap();
    gpu.set_environment(Some(&hdr)).unwrap();
    let plain = viewport.render_offscreen(&document);
    assert_eq!(pixel(&plain, WIDTH / 2, 20), BACKGROUND, "off by default");
    assert!(viewport.set_lighting(mishmesh_viewport::Lighting {
        background: true,
        ..viewport.lighting()
    }));
    let shown = viewport.render_offscreen(&document);
    save("environment-background.png", &shown);
    let [r, _, b, _] = pixel(&shown, WIDTH / 2, 20);
    assert!(r > 100 && b < 20, "red sky above: {r}, {b}");
    let [r, _, b, _] = pixel(&shown, WIDTH / 2, HEIGHT - 20);
    assert!(b > 100 && r < 20, "blue ground below: {r}, {b}");
    gpu.set_environment(None).unwrap();
}

#[test]
fn the_uv_editor_shows_the_meshs_uvs_and_moves_islands() {
    let Some(gpu) = gpu() else { return };
    let mut document = duck();
    let store = document.store();
    let mesh_node = store
        .rows::<mishmesh_document::Node>()
        .find(|&n| {
            store
                .get(mishmesh_document::Node::MESH, n)
                .ok()
                .copied()
                .flatten()
                .is_some()
        })
        .expect("a mesh node");
    let mesh = store
        .get(mishmesh_document::Node::MESH, mesh_node)
        .unwrap()
        .unwrap();
    let texture = mishmesh_runtime::uv::mesh_textures(store, mesh)[0].texture;
    let mut viewport = gpu.create_offscreen_viewport(WIDTH, HEIGHT);
    viewport.set_uv_editor(true);
    viewport.set_uv_texture(Some(texture));
    viewport.set_view_label("UV Editor");
    let empty = viewport.render_offscreen(&document);
    save("uv-empty.png", &empty);
    document.select(&[mesh_node], SelectMode::Replace);
    let frame = viewport.render_offscreen(&document);
    save("uv.png", &frame);
    // The texture fills the square in the middle (the duck's is mostly yellow).
    let [r, g, b, _] = pixel(&frame, WIDTH / 2 + 37, HEIGHT / 2 + 23);
    assert!(
        r > 100 || g > 100 || b > 100,
        "the texture shows: {r} {g} {b}"
    );

    // Find a pixel over an island by scanning for one that selects something.
    let mut picked = None;
    'scan: for y in (40..HEIGHT - 40).step_by(6) {
        for x in (140..WIDTH - 140).step_by(6) {
            viewport.pointer_down(
                &mut document,
                x as f32,
                y as f32,
                mishmesh_viewport::Button::Left,
                Default::default(),
            );
            viewport.pointer_up(&mut document, mishmesh_viewport::Button::Left);
            if !viewport.uv_selected_faces().is_empty() {
                picked = Some((x as f32, y as f32));
                break 'scan;
            }
        }
    }
    let (x, y) = picked.expect("an island under some pixel");
    let selected = viewport.uv_selected_faces().to_vec();
    let selected_frame = viewport.render_offscreen(&document);
    save("uv-selected.png", &selected_frame);

    // Dragging it moves its UVs, as one undo step.
    viewport.pointer_down(
        &mut document,
        x,
        y,
        mishmesh_viewport::Button::Left,
        Default::default(),
    );
    for step in 1..=5 {
        viewport.pointer_move(&mut document, x + step as f32 * 8.0, y);
    }
    viewport.pointer_up(&mut document, mishmesh_viewport::Button::Left);
    let form =
        mishmesh_runtime::edit::editable(document.store(), mesh).expect("promoted by the move");
    let attribute = form.form.attribute("TEXCOORD_0").unwrap();
    let corner = form.form.face_corners(selected[0]).next().unwrap();
    let moved = mishmesh_mesh::polygon::uv::corner_uv(&form.form, attribute, corner);
    let moved_frame = viewport.render_offscreen(&document);
    save("uv-moved.png", &moved_frame);
    document.undo();
    let before = mishmesh_document::promoted_form(document.store(), mesh)
        .unwrap()
        .map(|(f, _)| f)
        .unwrap_or_else(|| {
            (*mishmesh_runtime::edit::editable(document.store(), mesh).unwrap()).clone()
        });
    let original = mishmesh_mesh::polygon::uv::corner_uv(
        &before.form,
        before.form.attribute("TEXCOORD_0").unwrap(),
        corner,
    );
    assert!(moved[0] > original[0] + 0.01, "{moved:?} {original:?}");
    assert!((moved[1] - original[1]).abs() < 1e-4);
}

#[test]
fn orthographic_axis_views_draw_the_grid_face_on() {
    let Some(gpu) = gpu() else { return };
    let document = duck();
    let mut viewport = gpu.create_offscreen_viewport(WIDTH, HEIGHT);
    viewport.frame_scene(document.store());
    viewport.set_orthographic(true);
    viewport.view_from(AxisView::Front, false);
    assert_eq!(viewport.axis_view(), Some(AxisView::Front));
    let front = viewport.render_offscreen(&document);
    save("front-ortho.png", &front);
    // The grid covers the view: lines show near the edges, away from the duck.
    assert!(drawn(&front, (0, 0), (120, HEIGHT)) > 200);
    viewport.view_from(AxisView::Top, false);
    let top = viewport.render_offscreen(&document);
    save("top-ortho.png", &top);
    assert_eq!(viewport.axis_view(), Some(AxisView::Top));
}

/// Zooming out across a change of grid level, frame after frame: no frame differs from the one
/// before much more than its neighbours do, as it would if a level of lines switched strength.
#[test]
fn the_grid_fades_between_levels_as_the_view_zooms() {
    let Some(gpu) = gpu() else { return };
    let document = Document::new();
    let mut viewport = gpu.create_offscreen_viewport(WIDTH, HEIGHT);
    let mut camera = *viewport.camera();
    // Levels change at a distance of 80 (8 · 10); from 10^0.9 to 10^1.1 of 8, in small steps.
    let frames: Vec<Vec<u8>> = (0..=40)
        .map(|step| {
            camera.distance = 8.0 * 10f32.powf(0.9 + step as f32 * 0.005);
            viewport.set_camera(camera);
            viewport.render_offscreen(&document)
        })
        .collect();
    let changes: Vec<f64> = frames
        .windows(2)
        .map(|pair| {
            pair[0]
                .iter()
                .zip(&pair[1])
                .map(|(&a, &b)| f64::from(a.abs_diff(b)))
                .sum::<f64>()
                / pair[0].len() as f64
        })
        .collect();
    save("grid-level-before.png", &frames[19]);
    save("grid-level-after.png", &frames[21]);
    // Lines move with every step of the zoom, so each change is compared with its neighbours'.
    let largest = changes
        .windows(3)
        .map(|three| three[1] / ((three[0] + three[2]) * 0.5))
        .fold(0.0, f64::max);
    assert!(
        largest < 1.05,
        "a change {largest:.3} times its neighbours': {changes:.3?}"
    );
}
