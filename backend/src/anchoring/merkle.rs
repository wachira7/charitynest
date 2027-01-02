//! A Merkle tree: many hashes combined, two at a time, into one (the root).
//!
//! Anyone holding the root can check that one leaf is in the tree from just the
//! sibling hashes on its path, without seeing the other leaves. Must match
//! `CharityRegistry.sol`: leaves are `keccak256(0x00 ++ record_hash)`, and a pair is
//! hashed smaller first, so a proof needn't say which side each sibling is on.

use alloy::primitives::{B256, keccak256};

/// The leaf for a record hash. The prefix keeps leaves and inner nodes distinct.
pub fn leaf(record_hash: B256) -> B256 {
    let mut input = [0u8; 33]; // input[0] stays 0x00
    input[1..].copy_from_slice(record_hash.as_slice());
    keccak256(input)
}

fn pair(a: B256, b: B256) -> B256 {
    let (first, second) = if a <= b { (a, b) } else { (b, a) };
    keccak256([first.as_slice(), second.as_slice()].concat())
}

/// The next level up: each pair combined; an odd one out moves up unchanged.
fn parents(level: &[B256]) -> Vec<B256> {
    level
        .chunks(2)
        // Slice patterns: a chunk has two nodes, or one at the end of an odd level.
        .map(|chunk| match chunk {
            [a, b] => pair(*a, *b),
            rest => rest[0],
        })
        .collect()
}

/// The root of these leaves, or `None` if there are none.
pub fn root(leaves: &[B256]) -> Option<B256> {
    let mut level = leaves.to_vec();
    while level.len() > 1 {
        level = parents(&level);
    }
    level.first().copied()
}

/// The sibling hashes from `leaves[index]` up to the root.
pub fn proof(leaves: &[B256], mut index: usize) -> Vec<B256> {
    let mut proof = Vec::new();
    let mut level = leaves.to_vec();
    while level.len() > 1 {
        // `^ 1` flips the last bit: 0↔1, 2↔3, ... the other half of the pair.
        if let Some(sibling) = level.get(index ^ 1) {
            proof.push(*sibling);
        }
        level = parents(&level);
        index /= 2;
    }
    proof
}

/// Whether `proof` leads from `leaf` to `root`: the same check the contract does.
pub fn verify(root: B256, leaf: B256, proof: &[B256]) -> bool {
    proof
        .iter()
        .fold(leaf, |hash, sibling| pair(hash, *sibling))
        == root
}

#[cfg(test)]
mod tests {
    use super::*;

    fn leaves(n: u8) -> Vec<B256> {
        (0..n).map(|i| leaf(B256::repeat_byte(i))).collect()
    }

    #[test]
    fn every_leaf_has_a_valid_proof_whatever_the_size() {
        for n in 1..=33 {
            let leaves = leaves(n);
            let root = root(&leaves).unwrap();
            for (i, l) in leaves.iter().enumerate() {
                let proof = proof(&leaves, i);
                assert!(verify(root, *l, &proof), "leaf {i} of {n}");
                assert!(!verify(root, leaf(B256::repeat_byte(200)), &proof));
            }
        }
    }

    #[test]
    fn any_change_changes_the_root() {
        let original = leaves(5);
        for i in 0..5 {
            let mut changed = original.clone();
            changed[i] = leaf(B256::repeat_byte(99));
            assert_ne!(root(&changed), root(&original));
        }
        assert_ne!(root(&original[..4]), root(&original), "a missing leaf");
        assert_eq!(root(&[]), None);
    }
}
