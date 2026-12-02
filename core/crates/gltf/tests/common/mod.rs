//! Helpers shared by the glTF integration tests.

// Each test binary uses a different subset of these.
#![allow(dead_code)]

use mishmesh_document as doc;
use mishmesh_store::{Read, Row, Store};

/// Every row of `T` in `a` equals the row with the same handle in `b`.
pub fn same_table<T: Row + PartialEq + std::fmt::Debug>(
    a: &Store,
    b: &Store,
) -> Result<(), String> {
    if a.count::<T>() != b.count::<T>() {
        return Err(format!(
            "{}: {} vs {} rows",
            T::TABLE_NAME,
            a.count::<T>(),
            b.count::<T>()
        ));
    }
    for (ha, hb) in a.rows::<T>().zip(b.rows::<T>()) {
        if ha != hb {
            return Err(format!("{}: handles {ha:?} vs {hb:?}", T::TABLE_NAME));
        }
        let (ra, rb) = (a.get_row(ha).unwrap(), b.get_row(hb).unwrap());
        if ra != rb {
            return Err(format!(
                "{} row {}: {ra:?}\nvs {rb:?}",
                T::TABLE_NAME,
                ha.index()
            ));
        }
    }
    Ok(())
}

/// Both stores hold the same document, row for row, except `Asset::generator`, which export
/// always sets to MishMesh.
pub fn same_document(a: &Store, b: &Store) -> Result<(), String> {
    let asset = |store: &Store| {
        store.rows::<doc::Asset>().next().map(|h| doc::Asset {
            generator: None,
            ..store.get_row(h).unwrap()
        })
    };
    if asset(a) != asset(b) {
        return Err(format!("Asset: {:?}\nvs {:?}", asset(a), asset(b)));
    }
    same_table::<doc::Scene>(a, b)?;
    same_table::<doc::SceneRoot>(a, b)?;
    same_table::<doc::Node>(a, b)?;
    same_table::<doc::Mesh>(a, b)?;
    same_table::<doc::Primitive>(a, b)?;
    same_table::<doc::Material>(a, b)?;
    same_table::<doc::MaterialEmissiveStrength>(a, b)?;
    same_table::<doc::MaterialUnlit>(a, b)?;
    same_table::<doc::MaterialIor>(a, b)?;
    same_table::<doc::MaterialSpecular>(a, b)?;
    same_table::<doc::MaterialClearcoat>(a, b)?;
    same_table::<doc::MaterialSheen>(a, b)?;
    same_table::<doc::MaterialTransmission>(a, b)?;
    same_table::<doc::MaterialVolume>(a, b)?;
    same_table::<doc::MaterialIridescence>(a, b)?;
    same_table::<doc::MaterialAnisotropy>(a, b)?;
    same_table::<doc::MaterialDispersion>(a, b)?;
    same_table::<doc::MaterialDiffuseTransmission>(a, b)?;
    same_table::<doc::Light>(a, b)?;
    same_table::<doc::NodeLight>(a, b)?;
    same_table::<doc::MeshInstances>(a, b)?;
    same_table::<doc::MaterialVariant>(a, b)?;
    same_table::<doc::VariantMapping>(a, b)?;
    same_table::<doc::Texture>(a, b)?;
    same_table::<doc::Sampler>(a, b)?;
    same_table::<doc::Image>(a, b)?;
    same_table::<doc::Camera>(a, b)?;
    same_table::<doc::Skin>(a, b)?;
    same_table::<doc::SkinJoint>(a, b)?;
    same_table::<doc::Animation>(a, b)?;
    same_table::<doc::AnimationSampler>(a, b)?;
    same_table::<doc::AnimationChannel>(a, b)
}
