//! Converting every image (File → Convert Images To) as a background job.

use std::path::Path;

use mishmesh_document as doc;
use mishmesh_runtime::images::ConvertJob;
use mishmesh_runtime::progress::Progress;
use mishmesh_runtime::{Document, files};
use mishmesh_store::Read;
use serde_json::json;

fn textured() -> Document {
    files::open(
        &Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../gltf/tests/samples/BoxTextured/BoxTextured.glb"),
    )
    .unwrap()
}

fn first_image_starts_with(document: &Document, magic: &[u8]) -> bool {
    let read = document.store();
    let image = read.rows::<doc::Image>().next().unwrap();
    read.get(doc::Image::DATA, image)
        .unwrap()
        .starts_with(magic)
}

#[test]
fn the_job_converts_every_image_as_one_undo_step() {
    let mut document = textured();
    let job = document
        .with_scratch(|tx| ConvertJob::prepare(tx, &json!({"format": "webp"})))
        .unwrap();
    assert_eq!(job.len(), 1);
    // Encoding reads none of the document: it can change meanwhile.
    let encoded = job.encode(&Progress::new()).unwrap();
    document
        .try_transaction("Convert Images", |tx| job.finish(tx, encoded))
        .unwrap();
    assert!(first_image_starts_with(&document, b"RIFF"));
    assert_eq!(document.store().count::<doc::TextureWebp>(), 1);
    document.undo();
    assert!(first_image_starts_with(&document, b"\x89PNG"));
    assert_eq!(document.store().count::<doc::TextureWebp>(), 0);
}

#[test]
fn a_cancelled_job_has_nothing_to_apply() {
    let mut document = textured();
    let job = document
        .with_scratch(|tx| ConvertJob::prepare(tx, &json!({"format": "jpeg"})))
        .unwrap();
    let progress = Progress::new();
    progress.cancel();
    assert!(job.encode(&progress).is_none());
}

#[test]
fn the_command_converts_every_image_too() {
    let mut document = textured();
    document
        .run("image.convert", &json!({"format": "jpeg"}))
        .unwrap();
    assert!(first_image_starts_with(&document, b"\xFF\xD8"));
    // Already JPEG: nothing to do, and no failure.
    document
        .run("image.convert", &json!({"format": "jpeg"}))
        .unwrap();
}
