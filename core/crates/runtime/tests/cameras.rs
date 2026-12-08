//! Making cameras (ADR-0046): Add → Camera, Camera From View, Align Active Camera to View.

use glam::{Mat4, Quat, Vec3};
use mishmesh_document as doc;
use mishmesh_runtime::{Document, SelectMode, ViewPose, cameras::view_pose, pack};
use mishmesh_store::{Handle, Read};
use serde_json::json;

fn world(read: &impl Read, node: Handle<doc::Node>) -> Mat4 {
    let mut matrix = Mat4::IDENTITY;
    let mut at = Some(node);
    while let Some(n) = at {
        let row = read.get_row(n).unwrap();
        matrix = Mat4::from_scale_rotation_translation(
            Vec3::from(row.scale),
            Quat::from_array(row.rotation),
            Vec3::from(row.translation),
        ) * matrix;
        at = row.parent;
    }
    matrix
}

fn a_view() -> ViewPose {
    view_pose(
        Vec3::new(4.0, 3.0, 5.0),
        Vec3::new(-4.0, -2.0, -5.0),
        Vec3::Y,
        doc::Projection::Perspective {
            aspect_ratio: Some(1.5),
            yfov: 0.7,
            zfar: None,
            znear: 0.02,
        },
    )
}

/// `node` sits at the view's eye, looking where it looks, with its up.
fn assert_sees_as(read: &impl Read, node: Handle<doc::Node>, view: &ViewPose) {
    let matrix = world(read, node);
    let rotation = Quat::from_array(view.rotation);
    assert!(
        matrix
            .w_axis
            .truncate()
            .abs_diff_eq(Vec3::from(view.translation), 1e-4)
    );
    let forward = matrix.transform_vector3(Vec3::NEG_Z).normalize();
    let up = matrix.transform_vector3(Vec3::Y).normalize();
    assert!(
        forward.abs_diff_eq(rotation * Vec3::NEG_Z, 1e-4),
        "{forward}"
    );
    assert!(up.abs_diff_eq(rotation * Vec3::Y, 1e-4), "{up}");
}

#[test]
fn a_view_pose_looks_along_the_view() {
    let view = a_view();
    let rotation = Quat::from_array(view.rotation);
    let forward = Vec3::new(-4.0, -2.0, -5.0).normalize();
    assert!((rotation * Vec3::NEG_Z).abs_diff_eq(forward, 1e-5));
    // Level: the camera's right stays horizontal.
    assert!((rotation * Vec3::X).y.abs() < 1e-5);
    assert!((rotation * Vec3::Y).y > 0.0);
}

#[test]
fn add_camera_goes_to_the_placement_point() {
    let mut document = Document::new();
    document.set_placement([1.0, 2.0, 3.0]);
    document.set_view(Some(a_view()));
    document.run("camera.add", &json!({})).unwrap();
    let node = document.selection()[0];
    let read = document.store();
    let row = read.get_row(node).unwrap();
    assert_eq!(row.translation, [1.0, 2.0, 3.0]);
    assert_eq!(row.rotation, a_view().rotation);
    let camera = row.camera.unwrap();
    assert_eq!(
        *read.get(doc::Camera::PROJECTION, camera).unwrap(),
        doc::Projection::default()
    );

    // Without a view (a script), it looks along -Z.
    let mut document = Document::new();
    document.run("camera.add", &json!({})).unwrap();
    let node = document.selection()[0];
    assert_eq!(
        document.store().get_row(node).unwrap().rotation,
        [0.0, 0.0, 0.0, 1.0]
    );
}

#[test]
fn a_camera_from_the_view_sees_what_it_sees() {
    let mut document = Document::new();
    assert!(document.run("camera.add_from_view", &json!({})).is_err());
    let view = a_view();
    document.set_view(Some(view));
    document.run("camera.add_from_view", &json!({})).unwrap();
    let node = document.selection()[0];
    let read = document.store();
    assert_sees_as(read, node, &view);
    let camera = read.get(doc::Node::CAMERA, node).unwrap().unwrap();
    assert_eq!(
        *read.get(doc::Camera::PROJECTION, camera).unwrap(),
        view.projection
    );

    // It's written, and read back, as it is.
    let again = Document::open(&document.export_glb(), &mut |_| Err(String::new())).unwrap();
    let read = again.store();
    let node = read
        .rows::<doc::Node>()
        .find(|&n| read.get(doc::Node::CAMERA, n).unwrap().is_some())
        .unwrap();
    assert_sees_as(read, node, &view);
}

#[test]
fn align_moves_the_active_camera_under_its_parent() {
    let mut document = Document::new();
    document.run("node.add", &json!({"name": "Rig"})).unwrap();
    let rig = document.selection()[0];
    document
        .run(
            "node.set_transform",
            &json!({"node": pack(rig), "translation": [0.0, 1.0, -2.0], "rotation_euler": [0.0, 40.0, 0.0], "scale": [2.0, 2.0, 2.0]}),
        )
        .unwrap();
    document.set_view(Some(a_view()));
    document.run("camera.add", &json!({})).unwrap();
    let camera = document.selection()[0];
    document.with_transaction("Parent", |tx| {
        let roots: Vec<_> = tx.rows_by(doc::SceneRoot::NODE, camera).collect();
        for root in roots {
            tx.delete(root).unwrap();
        }
        tx.set(doc::Node::PARENT, camera, Some(rig)).unwrap();
    });
    document.select(&[camera], SelectMode::Replace);

    let view = view_pose(
        Vec3::new(-3.0, 6.0, 2.0),
        Vec3::new(1.0, -1.0, 0.5),
        Vec3::Y,
        doc::Projection::default(),
    );
    document.set_view(Some(view));
    let lens = {
        let read = document.store();
        let c = read.get(doc::Node::CAMERA, camera).unwrap().unwrap();
        *read.get(doc::Camera::PROJECTION, c).unwrap()
    };
    document.run("camera.align_to_view", &json!({})).unwrap();
    let read = document.store();
    assert_sees_as(read, camera, &view);
    // Its lens stays.
    let c = read.get(doc::Node::CAMERA, camera).unwrap().unwrap();
    assert_eq!(*read.get(doc::Camera::PROJECTION, c).unwrap(), lens);
    assert_eq!(read.get(doc::Node::PARENT, camera).unwrap(), &Some(rig));
}

#[test]
fn align_refuses_what_it_cant_move() {
    // A node without a camera.
    let mut document = Document::new();
    document.run("node.add", &json!({})).unwrap();
    document.set_view(Some(a_view()));
    assert!(document.run("camera.align_to_view", &json!({})).is_err());

    // An animated camera: Cameras.glb's isn't, so animate one.
    let mut document = Document::new();
    document.set_view(Some(a_view()));
    document.run("camera.add", &json!({})).unwrap();
    let camera = document.selection()[0];
    document.with_transaction("Animate", |tx| {
        let animation = tx.insert_row(doc::Animation::default());
        let sampler = tx.insert_row(doc::AnimationSampler {
            animation: Some(animation),
            ..Default::default()
        });
        tx.insert_row(doc::AnimationChannel {
            animation: Some(animation),
            sampler: Some(sampler),
            target_node: Some(camera),
            target_path: doc::TargetPath::Translation,
            ..Default::default()
        });
    });
    let error = document
        .run("camera.align_to_view", &json!({}))
        .unwrap_err();
    assert!(error.to_string().contains("animated"), "{error}");
}
