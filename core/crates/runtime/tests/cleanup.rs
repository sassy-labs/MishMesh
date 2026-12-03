//! File → Clean Up → Remove Unused Objects (ADR-0037).

use mishmesh_document as doc;
use mishmesh_runtime::Document;
use mishmesh_store::Read;
use serde_json::json;

#[test]
fn removes_unused_objects_once_and_undoes() {
    let json = json!({
        "asset": { "version": "2.0" },
        "materials": [{ "name": "spare" }],
        "nodes": [{ "name": "Shown" }, { "name": "Parked" }],
        "scenes": [{ "nodes": [0] }],
        "scene": 0
    });
    let mut document = Document::open(json.to_string().as_bytes(), &mut |uri| {
        Err(format!("no {uri}"))
    })
    .unwrap();
    let info = document
        .commands()
        .find(|c| c.id == "document.remove_unused")
        .unwrap();
    assert_eq!(info.menu, Some("File/Clean Up"));

    document.run("document.remove_unused", &json!({})).unwrap();
    assert_eq!(document.store().count::<doc::Node>(), 1);
    assert_eq!(document.store().count::<doc::Material>(), 0);
    // A second run has nothing to do, and says so.
    assert!(document.run("document.remove_unused", &json!({})).is_err());

    document.undo();
    assert_eq!(document.store().count::<doc::Node>(), 2);
    assert_eq!(document.store().count::<doc::Material>(), 1);
}
