//! Physics (ADR-0029): the glTF physics extensions as document data, and simulating them.

use mishmesh_document as doc;
use mishmesh_runtime::Document;
use mishmesh_store::Read;
use serde_json::json;

/// A ground box (static) and a ball above it (a rigid body), with a material, a filter, a
/// trigger and a joint from the ball to the ground.
pub fn scene() -> Document {
    let json = json!({
        "asset": {"version": "2.0"},
        "extensionsUsed": ["KHR_implicit_shapes", "KHR_physics_rigid_bodies"],
        "extensions": {
            "KHR_implicit_shapes": {"shapes": [
                {"type": "box", "box": {"size": [10.0, 1.0, 10.0]}},
                {"type": "sphere", "sphere": {"radius": 0.5}, "name": "Ball"}
            ]},
            "KHR_physics_rigid_bodies": {
                "physicsMaterials": [{"staticFriction": 0.4, "dynamicFriction": 0.3, "restitution": 0.8, "restitutionCombine": "maximum"}],
                "collisionFilters": [{"collisionSystems": ["props"], "notCollideWithSystems": ["ghosts"]}],
                "physicsJoints": [{"limits": [{"angularAxes": [0], "min": -0.5, "max": 0.5}]}]
            }
        },
        "scenes": [{"nodes": [0, 1, 2]}],
        "nodes": [
            {"name": "Ground", "translation": [0.0, -0.5, 0.0],
             "extensions": {"KHR_physics_rigid_bodies": {"collider": {"geometry": {"shape": 0}}}}},
            {"name": "Ball", "translation": [0.0, 3.0, 0.0],
             "extensions": {"KHR_physics_rigid_bodies": {
                "motion": {"mass": 2.0, "linearVelocity": [1.0, 0.0, 0.0]},
                "collider": {"geometry": {"shape": 1}, "physicsMaterial": 0, "collisionFilter": 0},
                "joint": {"connectedNode": 0, "joint": 0, "enableCollision": true}
             }}},
            {"name": "Zone", "extensions": {"KHR_physics_rigid_bodies": {"trigger": {"geometry": {"shape": 0}}}}}
        ]
    });
    Document::open(json.to_string().as_bytes(), &mut |_| Err(String::new())).unwrap()
}

fn check(document: &Document) {
    let store = document.store();
    assert_eq!(store.count::<doc::Shape>(), 2);
    let ball = store
        .rows::<doc::Node>()
        .find(|&n| store.get(doc::Node::NAME, n).unwrap().as_deref() == Some("Ball"))
        .unwrap();
    let body = store.rows_by(doc::RigidBody::NODE, ball).next().unwrap();
    assert_eq!(*store.get(doc::RigidBody::MASS, body).unwrap(), Some(2.0));
    assert_eq!(
        *store.get(doc::RigidBody::LINEAR_VELOCITY, body).unwrap(),
        [1.0, 0.0, 0.0]
    );
    let collider = store
        .get_row(store.rows_by(doc::Collider::NODE, ball).next().unwrap())
        .unwrap();
    let shape = store.get_row(collider.shape.unwrap()).unwrap();
    assert_eq!(shape.kind, doc::ShapeKind::Sphere);
    assert_eq!(shape.radius, 0.5);
    let material = store.get_row(collider.material.unwrap()).unwrap();
    assert_eq!(
        (material.restitution, material.restitution_combine),
        (0.8, doc::Combine::Maximum)
    );
    let filter = store.get_row(collider.filter.unwrap()).unwrap();
    assert_eq!(*filter.not_collide_with, ["ghosts"]);
    let joint = store
        .get_row(store.rows_by(doc::NodeJoint::NODE, ball).next().unwrap())
        .unwrap();
    assert!(joint.enable_collision);
    assert!(
        store
            .get_row(joint.joint.unwrap())
            .unwrap()
            .definition
            .unwrap()["limits"]
            .is_array()
    );
    assert_eq!(store.count::<doc::Trigger>(), 1);
    // The ground has a static collider and no rigid body.
    assert_eq!(store.count::<doc::RigidBody>(), 1);
    assert_eq!(store.count::<doc::Collider>(), 2);
}

#[test]
fn physics_extensions_import_and_round_trip() {
    let document = scene();
    check(&document);
    let reopened = Document::open(&document.export_glb(), &mut |_| Err(String::new())).unwrap();
    check(&reopened);
    let again = Document::open(&reopened.export_glb(), &mut |_| Err(String::new())).unwrap();
    check(&again);
}

#[test]
fn nodes_get_physics_from_add_component_and_new_shapes() {
    let mut document = Document::new();
    document.run("node.add", &json!({ "name": "Box" })).unwrap();
    let node = *document.selection().last().unwrap();
    let sections = mishmesh_runtime::inspector::inspect(
        document.store(),
        "Node",
        mishmesh_runtime::pack(node),
    );
    let addable: Vec<String> = sections[0]["addable"]
        .as_array()
        .unwrap()
        .iter()
        .map(|a| a["table"].as_str().unwrap().to_owned())
        .collect();
    for table in ["RigidBody", "Collider", "Trigger", "NodeJoint"] {
        assert!(addable.contains(&table.to_owned()), "{table}");
    }
    document
        .run(
            "object.add_component",
            &json!({"table": "Collider", "owner": mishmesh_runtime::pack(node).to_string()}),
        )
        .unwrap();
    let collider = document.store().rows::<doc::Collider>().next().unwrap();
    document
        .run("object.new", &json!({"table": "Shape", "assign": {"table": "Collider", "row": mishmesh_runtime::pack(collider).to_string(), "column": "shape"}}))
        .unwrap();
    assert!(
        document
            .store()
            .get(doc::Collider::SHAPE, collider)
            .unwrap()
            .is_some()
    );
}

#[test]
fn the_ball_falls_onto_the_ground_and_applying_keeps_it_there() {
    let mut document = scene();
    let store = document.store();
    let ball = store
        .rows::<doc::Node>()
        .find(|&n| store.get(doc::Node::NAME, n).unwrap().as_deref() == Some("Ball"))
        .unwrap();
    let height =
        |document: &Document| mishmesh_runtime::anim::posed_trs(document.store(), ball).0[1];
    assert_eq!(height(&document), 3.0);
    document.start_physics();
    assert!(document.physics_running());
    let mut lowest: f32 = 3.0;
    for _ in 0..300 {
        document.step_physics(1.0 / 60.0);
        lowest = lowest.min(height(&document));
    }
    let rest = height(&document);
    // It fell, didn't go through the ground (top at 0, radius 0.5), and came to rest on it.
    assert!(lowest > 0.3 && lowest < 0.7, "lowest {lowest}");
    assert!(rest > 0.3 && rest < 1.0, "rest {rest}");
    // Its velocity carried it along X.
    assert!(mishmesh_runtime::anim::posed_trs(document.store(), ball).0[0] > 0.5);
    // Not an edit: the file isn't modified and nothing is undoable.
    assert!(document.undo_label().is_none());
    assert_eq!(
        *document.store().get(doc::Node::TRANSLATION, ball).unwrap(),
        [0.0, 3.0, 0.0]
    );

    document
        .run("physics.apply", &serde_json::json!({}))
        .unwrap();
    document.stop_physics();
    let applied = *document.store().get(doc::Node::TRANSLATION, ball).unwrap();
    assert!((applied[1] - rest).abs() < 1e-4);
    assert_eq!(document.undo_label(), Some("Apply Simulation"));
    // Stopped, it shows its (now applied) transform.
    assert!((height(&document) - rest).abs() < 1e-4);
}

#[test]
fn stopping_puts_everything_back() {
    let mut document = scene();
    document.start_physics();
    for _ in 0..30 {
        document.step_physics(1.0 / 60.0);
    }
    document.stop_physics();
    assert!(!document.physics_running());
    assert_eq!(
        document
            .store()
            .count::<mishmesh_runtime::physics::PhysicsPose>(),
        0
    );
}

#[test]
fn a_jointed_ball_swings_like_a_pendulum() {
    // An anchor without a body (fixed), and a ball a metre away whose child pivot (at the anchor)
    // is locked to it: the joint's frames are its two nodes'.
    let json = json!({
        "asset": {"version": "2.0"},
        "extensions": {
            "KHR_implicit_shapes": {"shapes": [{"type": "sphere", "sphere": {"radius": 0.1}}]},
            "KHR_physics_rigid_bodies": {"physicsJoints": [{"limits": [{"linearAxes": [0, 1, 2], "min": 0.0, "max": 0.0}]}]}
        },
        "scenes": [{"nodes": [0, 1]}],
        "nodes": [
            {"name": "Anchor", "translation": [0.0, 3.0, 0.0]},
            {"name": "Bob", "translation": [1.0, 3.0, 0.0], "children": [2],
             "extensions": {"KHR_physics_rigid_bodies": {
                "motion": {"mass": 1.0},
                "collider": {"geometry": {"shape": 0}}
             }}},
            {"name": "Pivot", "translation": [-1.0, 0.0, 0.0],
             "extensions": {"KHR_physics_rigid_bodies": {"joint": {"connectedNode": 0, "joint": 0}}}}
        ]
    });
    let mut document =
        Document::open(json.to_string().as_bytes(), &mut |_| Err(String::new())).unwrap();
    let store = document.store();
    let bob = store
        .rows::<doc::Node>()
        .find(|&n| store.get(doc::Node::NAME, n).unwrap().as_deref() == Some("Bob"))
        .unwrap();
    document.start_physics();
    let mut lowest: f32 = 3.0;
    for _ in 0..60 {
        document.step_physics(1.0 / 60.0);
        let p = mishmesh_runtime::anim::posed_trs(document.store(), bob).0;
        lowest = lowest.min(p[1]);
        // The joint holds it on the circle around the anchor.
        let reach = ((p[0]).powi(2) + (p[1] - 3.0).powi(2) + p[2].powi(2)).sqrt();
        assert!((reach - 1.0).abs() < 0.1, "reach {reach}");
    }
    // It swung down, rather than falling free (which would take it 5 m in a second).
    assert!(lowest < 2.5 && lowest > 1.9, "lowest {lowest}");
}

/// A ball dropped onto a plane shape (`KHR_implicit_shapes`' plane, facing +Y) at y = 0: endless
/// and one-sided, endless and double-sided, and sized; each keeps its plane through export.
#[test]
fn planes_stop_the_ball_and_round_trip() {
    for plane in [
        json!({}),
        json!({"doubleSided": true}),
        json!({"sizeX": 4.0, "sizeZ": 2.0}),
    ] {
        let json = json!({
            "asset": {"version": "2.0"},
            "extensionsUsed": ["KHR_implicit_shapes", "KHR_physics_rigid_bodies"],
            "extensions": {"KHR_implicit_shapes": {"shapes": [
                {"type": "plane", "plane": plane},
                {"type": "sphere", "sphere": {"radius": 0.5}}
            ]}},
            "scenes": [{"nodes": [0, 1]}],
            "nodes": [
                {"name": "Floor", "extensions": {"KHR_physics_rigid_bodies": {"collider": {"geometry": {"shape": 0}}}}},
                {"name": "Ball", "translation": [0.0, 2.0, 0.0], "extensions": {"KHR_physics_rigid_bodies": {
                    "motion": {"mass": 1.0}, "collider": {"geometry": {"shape": 1}}}}}
            ]
        });
        let mut document =
            Document::open(json.to_string().as_bytes(), &mut |_| Err(String::new())).unwrap();
        let shape = |document: &Document| {
            let store = document.store();
            store
                .rows::<doc::Shape>()
                .map(|s| store.get_row(s).unwrap())
                .find(|s| s.kind == doc::ShapeKind::Plane)
                .expect("a plane")
        };
        let original = shape(&document);
        let reopened = Document::open(&document.export_glb(), &mut |_| Err(String::new())).unwrap();
        assert_eq!(shape(&reopened), original, "{plane}");

        let store = document.store();
        let ball = store
            .rows::<doc::Node>()
            .find(|&n| store.get(doc::Node::NAME, n).unwrap().as_deref() == Some("Ball"))
            .unwrap();
        document.start_physics();
        for _ in 0..180 {
            document.step_physics(1.0 / 60.0);
        }
        let rest = mishmesh_runtime::anim::posed_trs(document.store(), ball).0[1];
        assert!(rest > 0.4 && rest < 0.6, "{plane}: rests at {rest}");
        document.stop_physics();
    }
}

/// A floor whose mesh lies in its node's XY plane, turned to lie flat (as Blender writes
/// Z-up nodes), colliding as `geometry.mesh`; a ball above it; a kinematic spinner turned the same
/// way, spinning about its own Z. `geometry` is the floor's collider geometry.
fn mesh_floor(geometry: serde_json::Value) -> Document {
    let flat = [
        -std::f32::consts::FRAC_1_SQRT_2,
        0.0,
        0.0,
        std::f32::consts::FRAC_1_SQRT_2,
    ];
    let json = json!({
        "asset": {"version": "2.0"},
        "extensionsUsed": ["KHR_implicit_shapes", "KHR_physics_rigid_bodies"],
        "extensions": {"KHR_implicit_shapes": {"shapes": [{"type": "sphere", "sphere": {"radius": 0.5}}]}},
        "buffers": [{"byteLength": 60, "uri": "data:application/octet-stream;base64,AACgwAAAoMAAAAAAAACgQAAAoMAAAAAAAACgQAAAoEAAAAAAAACgwAAAoEAAAAAAAAABAAIAAAACAAMA"}],
        "bufferViews": [{"buffer": 0, "byteLength": 48}, {"buffer": 0, "byteOffset": 48, "byteLength": 12}],
        "accessors": [
            {"bufferView": 0, "componentType": 5126, "count": 4, "type": "VEC3", "min": [-5.0, -5.0, 0.0], "max": [5.0, 5.0, 0.0]},
            {"bufferView": 1, "componentType": 5123, "count": 6, "type": "SCALAR"}
        ],
        "meshes": [{"name": "Floor", "primitives": [{"attributes": {"POSITION": 0}, "indices": 1}]}],
        "scenes": [{"nodes": [0, 1, 2]}],
        "nodes": [
            {"name": "Floor", "rotation": flat, "mesh": 0,
             "extensions": {"KHR_physics_rigid_bodies": {"collider": {"geometry": geometry}}}},
            {"name": "Ball", "translation": [0.0, 2.0, 0.0], "extensions": {"KHR_physics_rigid_bodies": {
                "motion": {"mass": 1.0}, "collider": {"geometry": {"shape": 0}}}}},
            {"name": "Spinner", "translation": [20.0, 0.0, 0.0], "rotation": flat,
             "extensions": {"KHR_physics_rigid_bodies": {
                "motion": {"isKinematic": true, "angularVelocity": [0.0, 0.0, 2.0]}}}}
        ]
    });
    Document::open(json.to_string().as_bytes(), &mut |_| Err(String::new())).unwrap()
}

fn named(document: &Document, name: &str) -> mishmesh_store::Handle<doc::Node> {
    let store = document.store();
    store
        .rows::<doc::Node>()
        .find(|&n| store.get(doc::Node::NAME, n).unwrap().as_deref() == Some(name))
        .unwrap()
}

#[test]
fn mesh_colliders_are_meshes_in_their_nodes_space_and_kinematic_bodies_spin() {
    // glTF's `geometry.mesh`, and an earlier draft's `geometry.node` naming the node whose mesh
    // it is.
    for geometry in [json!({"mesh": 0}), json!({"node": 0})] {
        let mut document = mesh_floor(geometry.clone());
        let floor = named(&document, "Floor");
        let store = document.store();
        let collider = store.rows_by(doc::Collider::NODE, floor).next().unwrap();
        assert_eq!(
            store.get(doc::Collider::MESH, collider).unwrap(),
            store.get(doc::Node::MESH, floor).unwrap(),
            "{geometry}"
        );
        // Written as glTF names it now.
        let reopened = Document::open(&document.export_glb(), &mut |_| Err(String::new())).unwrap();
        let floor_again = named(&reopened, "Floor");
        let store_again = reopened.store();
        let collider_again = store_again
            .rows_by(doc::Collider::NODE, floor_again)
            .next()
            .unwrap();
        assert_eq!(
            store_again
                .get(doc::Collider::MESH, collider_again)
                .unwrap(),
            store_again.get(doc::Node::MESH, floor_again).unwrap()
        );

        // The ball lands on the floor, flat in the world, not standing on its edge.
        let ball = named(&document, "Ball");
        let spinner = named(&document, "Spinner");
        document.start_physics();
        for _ in 0..120 {
            document.step_physics(1.0 / 60.0);
        }
        let rest = mishmesh_runtime::anim::posed_trs(document.store(), ball).0[1];
        assert!(rest > 0.4 && rest < 0.6, "{geometry}: rests at {rest}");
        // Two seconds at 2 radians a second about its own Z, which points up in the world.
        let (place, turn, _) = mishmesh_runtime::anim::posed_trs(document.store(), spinner);
        assert!((glam::Vec3::from(place) - glam::Vec3::new(20.0, 0.0, 0.0)).length() < 1e-3);
        let flat = glam::Quat::from_rotation_x(-std::f32::consts::FRAC_PI_2);
        let expected = glam::Quat::from_rotation_y(4.0) * flat;
        assert!(
            glam::Quat::from_array(turn).dot(expected).abs() > 0.999,
            "{turn:?}"
        );
        document.stop_physics();
    }
}
