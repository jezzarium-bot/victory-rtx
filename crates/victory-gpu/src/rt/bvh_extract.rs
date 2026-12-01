//! Xbox RDNA2 BVH buffer walker and triangle/instance geometry extractor.
//!
//! Converts raw console BVH memory laid out for `image_bvh_intersect_ray` /
//! `image_bvh64_intersect_ray` (see [`victory_shader::bvh`]) into canonical
//! triangle soup + instance descriptors ready for D3D12 DXR BLAS/TLAS builds.
//!
//! Node vertex ordering preserves [`victory_shader::bvh::triangle_vertices`] so
//! DXR `CommittedTriangleBarycentrics()` `(u, v)` match Xbox `(i/det, j/det)`.

use std::collections::HashSet;

use victory_shader::bvh;

const TRIANGLE_NODE_BYTES: usize = 64;
const BOX16_NODE_BYTES: usize = 64;
const BOX32_NODE_BYTES: usize = 128;
const INSTANCE_NODE_BYTES: usize = 128;
const MAX_VISITED_NODES: usize = 1_000_000;

/// Metadata preserved per extracted triangle for debugging and barycentric checks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct TriangleMeta {
    pub(crate) node_offset: usize,
    pub(crate) triangle_index: u32,
    pub(crate) id_byte: u8,
    pub(crate) bary_i_vertex: u8,
    pub(crate) bary_j_vertex: u8,
}

/// Extracted RDNA2 kind-6 instance node (3x4 transform + metadata).
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct ExtractedInstance {
    pub(crate) node_offset: usize,
    pub(crate) transform: [[f32; 4]; 3],
    pub(crate) child_pointer: u32,
    pub(crate) instance_id: u32,
    pub(crate) mask: u8,
}

/// Geometry extracted from an Xbox BVH buffer for DXR acceleration structures.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct ExtractedGeometry {
    pub(crate) vertices: Vec<[f32; 3]>,
    pub(crate) indices: Vec<u32>,
    pub(crate) triangle_meta: Vec<TriangleMeta>,
    pub(crate) instances: Vec<ExtractedInstance>,
    pub(crate) aabb: ([f32; 3], [f32; 3]),
    pub(crate) visited_box_nodes: usize,
}

/// Errors produced when walking malformed or out-of-bounds BVH buffers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ExtractError {
    EmptyRoot,
    OutOfBounds { offset: usize, needed: usize, available: usize },
    NodeLimitExceeded { limit: usize },
}

impl std::fmt::Display for ExtractError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::EmptyRoot => write!(f, "root pointer is NONE"),
            Self::OutOfBounds { offset, needed, available } => {
                write!(
                    f,
                    "BVH node at offset {offset:#x} needs {needed} bytes, buffer has {available}"
                )
            }
            Self::NodeLimitExceeded { limit } => {
                write!(f, "BVH traversal exceeded {limit} visited nodes")
            }
        }
    }
}

impl std::error::Error for ExtractError {}

/// Encodes a 64-byte-aligned byte offset and node kind (`0..=7`) into a 32-bit BVH pointer.
pub(crate) fn encode_pointer(byte_offset: usize, kind: u32) -> u32 {
    debug_assert!(byte_offset.is_multiple_of(64));
    (((byte_offset >> 6) as u32) << 3) | (kind & 7)
}

/// Decodes a 32-bit BVH node pointer to a byte offset within the BVH buffer.
pub(crate) const fn pointer_byte_offset(pointer: u32) -> usize {
    ((pointer as usize) >> 3) << 6
}

fn read_dwords_64(buf: &[u8], offset: usize) -> Result<[u32; 28], ExtractError> {
    if offset.checked_add(TRIANGLE_NODE_BYTES).is_none_or(|end| end > buf.len()) {
        return Err(ExtractError::OutOfBounds {
            offset,
            needed: TRIANGLE_NODE_BYTES,
            available: buf.len(),
        });
    }
    let mut words = [0u32; 28];
    for (idx, w) in words[..16].iter_mut().enumerate() {
        let start = offset + idx * 4;
        *w = u32::from_le_bytes(buf[start..start + 4].try_into().unwrap());
    }
    Ok(words)
}

fn read_dwords_128(buf: &[u8], offset: usize) -> Result<[u32; 28], ExtractError> {
    if offset.checked_add(BOX32_NODE_BYTES).is_none_or(|end| end > buf.len()) {
        return Err(ExtractError::OutOfBounds {
            offset,
            needed: BOX32_NODE_BYTES,
            available: buf.len(),
        });
    }
    let mut words = [0u32; 28];
    for (idx, w) in words.iter_mut().enumerate() {
        let start = offset + idx * 4;
        *w = u32::from_le_bytes(buf[start..start + 4].try_into().unwrap());
    }
    Ok(words)
}

fn expand_aabb(aabb: &mut ([f32; 3], [f32; 3]), p: [f32; 3]) {
    for axis in 0..3 {
        aabb.0[axis] = aabb.0[axis].min(p[axis]);
        aabb.1[axis] = aabb.1[axis].max(p[axis]);
    }
}

fn box_valid(b: &[f32; 6]) -> bool {
    !b.iter().any(|v| v.is_nan()) && b[0] <= b[3] && b[1] <= b[4] && b[2] <= b[5]
}

/// Walks `bvh_bytes` starting from `root_pointer` and extracts canonical DXR geometry.
pub(crate) fn extract_from_bvh(
    bvh_bytes: &[u8],
    root_pointer: u32,
) -> Result<ExtractedGeometry, ExtractError> {
    if root_pointer == bvh::NONE {
        return Err(ExtractError::EmptyRoot);
    }

    let mut stack = vec![root_pointer];
    let mut seen_boxes: HashSet<usize> = HashSet::new();
    let mut seen_tris: HashSet<(usize, u32)> = HashSet::new();
    let mut seen_instances: HashSet<usize> = HashSet::new();

    let mut vertices = Vec::new();
    let mut indices = Vec::new();
    let mut triangle_meta = Vec::new();
    let mut instances = Vec::new();
    let mut aabb = ([f32::INFINITY; 3], [f32::NEG_INFINITY; 3]);
    let mut visited_nodes = 0usize;

    while let Some(ptr) = stack.pop() {
        if ptr == bvh::NONE {
            continue;
        }
        visited_nodes += 1;
        if visited_nodes > MAX_VISITED_NODES {
            return Err(ExtractError::NodeLimitExceeded {
                limit: MAX_VISITED_NODES,
            });
        }

        let kind = bvh::kind(u64::from(ptr));
        let offset = pointer_byte_offset(ptr);

        match kind {
            0..=3 => {
                if !seen_tris.insert((offset, kind)) {
                    continue;
                }
                let words = read_dwords_64(bvh_bytes, offset)?;
                let verts = bvh::triangle_vertices(&words, kind);
                if verts.iter().flatten().any(|v| !v.is_finite()) {
                    continue;
                }
                let base_vertex = vertices.len() as u32;
                vertices.extend_from_slice(&verts);
                indices.extend_from_slice(&[base_vertex, base_vertex + 1, base_vertex + 2]);
                for v in verts {
                    expand_aabb(&mut aabb, v);
                }
                let id_byte = ((words[15] >> (8 * kind)) & 0xff) as u8;
                triangle_meta.push(TriangleMeta {
                    node_offset: offset,
                    triangle_index: kind,
                    id_byte,
                    bary_i_vertex: id_byte & 3,
                    bary_j_vertex: (id_byte >> 2) & 3,
                });
            }
            4 => {
                if !seen_boxes.insert(offset) {
                    continue;
                }
                let _ = BOX16_NODE_BYTES;
                let words = read_dwords_64(bvh_bytes, offset)?;
                let children = bvh::children(&words);
                let boxes = bvh::boxes16(&words);
                // Push in reverse so child 0 is popped first (deterministic DFS order).
                for idx in (0..4).rev() {
                    if children[idx] != bvh::NONE && box_valid(&boxes[idx]) {
                        expand_aabb(&mut aabb, [boxes[idx][0], boxes[idx][1], boxes[idx][2]]);
                        expand_aabb(&mut aabb, [boxes[idx][3], boxes[idx][4], boxes[idx][5]]);
                        stack.push(children[idx]);
                    }
                }
            }
            5 => {
                if !seen_boxes.insert(offset) {
                    continue;
                }
                let words = read_dwords_128(bvh_bytes, offset)?;
                let children = bvh::children(&words);
                let boxes = bvh::boxes32(&words);
                for idx in (0..4).rev() {
                    if children[idx] != bvh::NONE && box_valid(&boxes[idx]) {
                        expand_aabb(&mut aabb, [boxes[idx][0], boxes[idx][1], boxes[idx][2]]);
                        expand_aabb(&mut aabb, [boxes[idx][3], boxes[idx][4], boxes[idx][5]]);
                        stack.push(children[idx]);
                    }
                }
            }
            6 => {
                if !seen_instances.insert(offset) {
                    continue;
                }
                if offset.checked_add(INSTANCE_NODE_BYTES).is_none_or(|end| end > bvh_bytes.len()) {
                    return Err(ExtractError::OutOfBounds {
                        offset,
                        needed: INSTANCE_NODE_BYTES,
                        available: bvh_bytes.len(),
                    });
                }
                let words = read_dwords_128(bvh_bytes, offset)?;
                let mut transform = [[0f32; 4]; 3];
                for (row_idx, row) in transform.iter_mut().enumerate() {
                    for (col_idx, cell) in row.iter_mut().enumerate() {
                        *cell = f32::from_bits(words[row_idx * 4 + col_idx]);
                    }
                }
                let child_pointer = words[12];
                let instance_id = words[13] & 0x00ff_ffff;
                let mask = ((words[14] >> 24) & 0xff) as u8;
                instances.push(ExtractedInstance {
                    node_offset: offset,
                    transform,
                    child_pointer,
                    instance_id,
                    mask,
                });
            }
            _ => {}
        }
    }

    if aabb.0[0].is_infinite() {
        aabb = ([0.0; 3], [0.0; 3]);
    }

    Ok(ExtractedGeometry {
        vertices,
        indices,
        triangle_meta,
        instances,
        aabb,
        visited_box_nodes: seen_boxes.len(),
    })
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    fn write_words(buf: &mut [u8], offset: usize, words: &[u32]) {
        for (i, w) in words.iter().enumerate() {
            let at = offset + i * 4;
            buf[at..at + 4].copy_from_slice(&w.to_le_bytes());
        }
    }

    pub(crate) fn pack_triangle_node(verts: &[[f32; 3]], id_dword: u32) -> [u32; 16] {
        let mut w = [0u32; 16];
        for (vi, v) in verts.iter().take(5).enumerate() {
            for c in 0..3 {
                w[vi * 3 + c] = v[c].to_bits();
            }
        }
        w[15] = id_dword;
        w
    }

    pub(crate) fn pack_box32_node(children: [u32; 4], boxes: [[f32; 6]; 4]) -> [u32; 28] {
        let mut w = [0u32; 28];
        w[..4].copy_from_slice(&children);
        for (b, coords) in boxes.iter().enumerate() {
            for (k, c) in coords.iter().enumerate() {
                w[4 + 6 * b + k] = c.to_bits();
            }
        }
        w
    }

    fn f32_to_half_bits(v: f32) -> u16 {
        let bits = v.to_bits();
        let sign = ((bits >> 31) & 1) as u16;
        let exp = ((bits >> 23) & 0xff) as i32;
        let mant = bits & 0x7f_ffff;
        if exp == 0 {
            return sign << 15;
        }
        let e16 = exp - 127 + 15;
        if e16 >= 31 {
            return (sign << 15) | (0x1f << 10);
        }
        if e16 <= 0 {
            return sign << 15;
        }
        (sign << 15) | ((e16 as u16) << 10) | ((mant >> 13) as u16)
    }

    fn pack_box16_node(children: [u32; 4], boxes: [[f32; 6]; 4]) -> [u32; 16] {
        let mut w = [0u32; 16];
        w[..4].copy_from_slice(&children);
        for (b, coords) in boxes.iter().enumerate() {
            for (k, c) in coords.iter().enumerate() {
                let half_idx = 6 * b + k;
                let h = u32::from(f32_to_half_bits(*c));
                w[4 + half_idx / 2] |= h << (16 * (half_idx % 2));
            }
        }
        w
    }

    #[test]
    fn extracts_single_and_multi_triangle_with_canonical_barycentric_order() {
        let tri0 = [[0.0, 2.0, 5.0], [2.0, -2.0, 5.0], [-2.0, -2.0, 5.0]];
        let fourth = [2.0, 2.0, 5.0];
        let mut buf = vec![0u8; 64];
        // Triangle 0 uses (0,1,2) with I=1, J=2 (id=9). Triangle 1 uses (1,3,2) with I=1, J=2.
        let words = pack_triangle_node(&[tri0[0], tri0[1], tri0[2], fourth], 9 | (9 << 8));
        write_words(&mut buf, 0, &words);

        let single = extract_from_bvh(&buf, encode_pointer(0, 0)).expect("extract tri0");
        assert_eq!(single.vertices, tri0);
        assert_eq!(single.indices, vec![0, 1, 2]);
        assert_eq!(single.triangle_meta.len(), 1);
        assert_eq!(single.triangle_meta[0].bary_i_vertex, 1);
        assert_eq!(single.triangle_meta[0].bary_j_vertex, 2);
        assert_eq!(single.aabb, ([-2.0, -2.0, 5.0], [2.0, 2.0, 5.0]));

        // Wrap both triangles under a kind-5 fp32 box node at offset 0 and tri node at offset 128.
        let mut tree = vec![0u8; 256];
        let root_ptr = encode_pointer(0, 5);
        let tri0_ptr = encode_pointer(128, 0);
        let tri1_ptr = encode_pointer(128, 1);
        let box_words = pack_box32_node(
            [tri0_ptr, tri1_ptr, bvh::NONE, bvh::NONE],
            [
                [-2.0, -2.0, 5.0, 2.0, 2.0, 5.0],
                [-2.0, -2.0, 5.0, 2.0, 2.0, 5.0],
                [0.0; 6],
                [0.0; 6],
            ],
        );
        write_words(&mut tree, 0, &box_words);
        write_words(&mut tree, 128, &words);

        let extracted = extract_from_bvh(&tree, root_ptr).expect("extract tree");
        assert_eq!(extracted.visited_box_nodes, 1);
        assert_eq!(extracted.indices, vec![0, 1, 2, 3, 4, 5]);
        assert_eq!(&extracted.vertices[3..6], &[tri0[1], fourth, tri0[2]]);
    }

    #[test]
    fn extracts_fp16_box_tree_and_resists_cycles_and_oob() {
        let mut buf = vec![0u8; 256];
        let box16_ptr = encode_pointer(0, 4);
        let tri_ptr = encode_pointer(64, 0);
        // Self-referential child[1] = box16_ptr must not infinite-loop!
        let box16_words = pack_box16_node(
            [tri_ptr, box16_ptr, bvh::NONE, bvh::NONE],
            [
                [-1.0, -1.0, 2.0, 1.0, 1.0, 4.0],
                [-1.0, -1.0, 2.0, 1.0, 1.0, 4.0],
                [0.0; 6],
                [0.0; 6],
            ],
        );
        let tri_words = pack_triangle_node(
            &[[0.0, 1.0, 3.0], [1.0, -1.0, 3.0], [-1.0, -1.0, 3.0]],
            9,
        );
        write_words(&mut buf, 0, &box16_words);
        write_words(&mut buf, 64, &tri_words);

        let extracted = extract_from_bvh(&buf, box16_ptr).expect("cycle-safe fp16 extract");
        assert_eq!(extracted.visited_box_nodes, 1);
        assert_eq!(extracted.indices.len(), 3);

        let oob_ptr = encode_pointer(512, 0);
        assert!(matches!(
            extract_from_bvh(&buf, oob_ptr),
            Err(ExtractError::OutOfBounds { .. })
        ));
        assert!(matches!(
            extract_from_bvh(&buf, bvh::NONE),
            Err(ExtractError::EmptyRoot)
        ));
    }
}
