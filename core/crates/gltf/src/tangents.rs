//! MikkTSpace tangents on export (ADR-0034): `TANGENT`s for triangle primitives whose material
//! uses a tangent frame (a normal map, a clearcoat normal map, anisotropy) but which have none.

use std::sync::Arc;

use mishmesh_document::Primitive;
use mishmesh_mesh::primitive::{
    AttributeData, ComponentType, ElementKind, Encoding, PrimitiveMode, SharedData, Values,
};
use mishmesh_mesh::tangents;
use mishmesh_store::Read;

/// `primitive` with MikkTSpace `TANGENT`s added, its vertices split where corners need different
/// tangents. `None` when it has tangents already, isn't a triangle list, its material uses no
/// tangent frame, or it lacks the normals or texture coordinates they come from.
pub(crate) fn with_tangents(read: &impl Read, primitive: &Primitive) -> Option<Primitive> {
    let attribute = |name: &str| {
        primitive
            .attributes
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, data)| data)
    };
    if primitive.mode != PrimitiveMode::Triangles || attribute("TANGENT").is_some() {
        return None;
    }
    let set = mishmesh_document::tangent_set(read, primitive.material?)?;
    let positions = attribute("POSITION")?;
    let count = positions.count();
    let triangles: Vec<[u32; 3]> = match &primitive.indices {
        Some(indices) => (0..indices.values.len() / 3)
            .map(|t| [0, 1, 2].map(|c| indices.values.get(t * 3 + c) as u32))
            .collect(),
        None => (0..count as u32 / 3)
            .map(|t| [t * 3, t * 3 + 1, t * 3 + 2])
            .collect(),
    };
    let corners = tangents::corner_tangents(
        &elements::<3>(positions, count)?,
        &elements::<3>(attribute("NORMAL")?, count)?,
        &elements::<2>(attribute(&format!("TEXCOORD_{set}"))?, count)?,
        &triangles,
    )?;
    let split = tangents::split(count, &triangles, &corners);
    let added = split.sources.len() > count;
    let gather = |data: &SharedData| {
        if added {
            Arc::new(data.gather(&split.sources))
        } else {
            data.clone()
        }
    };
    let mut attributes: Vec<(String, SharedData)> = primitive
        .attributes
        .iter()
        .map(|(name, data)| (name.clone(), gather(data)))
        .collect();
    attributes.push((
        "TANGENT".to_owned(),
        Arc::new(AttributeData {
            encoding: Encoding {
                component: ComponentType::F32,
                normalized: false,
                kind: ElementKind::Vec4,
            },
            values: Values::F32(split.tangents.iter().flatten().copied().collect()),
        }),
    ));
    attributes.sort_by(|a, b| a.0.cmp(&b.0));
    let targets = if added {
        Arc::new(
            primitive
                .targets
                .iter()
                .map(|target| {
                    target
                        .iter()
                        .map(|(name, data)| (name.clone(), gather(data)))
                        .collect()
                })
                .collect(),
        )
    } else {
        primitive.targets.clone()
    };
    let indices = if added {
        let wide = split.sources.len() > usize::from(u16::MAX);
        let component = match primitive.indices.as_ref().map(|i| i.encoding.component) {
            Some(ComponentType::U32) => ComponentType::U32,
            _ if wide => ComponentType::U32,
            Some(component) if component != ComponentType::U8 => component,
            _ => ComponentType::U16,
        };
        Some(Arc::new(AttributeData {
            encoding: Encoding {
                component,
                normalized: false,
                kind: ElementKind::Scalar,
            },
            values: Values::U32(split.triangles.iter().flatten().copied().collect()),
        }))
    } else {
        primitive.indices.clone()
    };
    Some(Primitive {
        attributes: Arc::new(attributes),
        targets,
        indices,
        ..primitive.clone()
    })
}

/// The first `count` elements of `data`, `N` components each.
fn elements<const N: usize>(data: &AttributeData, count: usize) -> Option<Vec<[f32; N]>> {
    let width = data.encoding.kind.components();
    (width >= N && data.count() >= count).then(|| {
        (0..count)
            .map(|e| std::array::from_fn(|i| data.values.get(e * width + i) as f32))
            .collect()
    })
}
