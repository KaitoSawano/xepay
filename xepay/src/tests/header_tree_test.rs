// Copyright (c) 2026 Aldianokto
// Distributed under the Apache License, see the accompanying
// file LICENSE or https://www.apache.org/licenses/LICENSE-2.0.

//! The header tree keeps branches apart. The branch the downloader follows is
//! always one connected chain of parent -> child headers, chosen by the
//! cumulative chainwork of its tip.

use xepay::block::Block;
use xepay::p2p::header_tree::HeaderTree;

/// Header `idx` (1-based) of branch `branch`, with the given cumulative work.
/// Its parent is the header below it on the same branch; header 1 hangs off the
/// common block "root" (a block the node already has).
fn hdr(branch: &str, idx: u64, cumulative_work: u128) -> Block {
    let mut b = Block::genesis();
    b.index = idx;
    b.hash = format!("{}{}", branch, idx);
    b.previous_hash = if idx == 1 {
        "root".to_string()
    } else {
        format!("{}{}", branch, idx - 1)
    };
    b.chainwork = cumulative_work;
    b.transactions.clear();
    b
}

fn assert_connected(path: &[Block]) {
    assert!(!path.is_empty());
    assert_eq!(path[0].previous_hash, "root");
    for w in path.windows(2) {
        assert_eq!(
            w[1].previous_hash, w[0].hash,
            "{} is not the child of {}",
            w[1].hash, w[0].hash
        );
        assert_eq!(w[1].index, w[0].index + 1);
    }
}

fn hashes(path: &[Block]) -> Vec<String> {
    path.iter().map(|b| b.hash.clone()).collect()
}

/// Cumulative work per height. B is ahead at heights 1-2, A at heights 3-6:
/// the old "one header per height, most work wins" rule would have produced
/// B1 B2 A3 A4 A5 A6, where A3 is not the child of B2.
const A: [u128; 6] = [10, 20, 30, 40, 50, 60];
const B: [u128; 6] = [15, 22, 29, 36, 43, 50];

fn two_branches() -> HeaderTree {
    let mut t = HeaderTree::new();
    for (i, (a, b)) in A.iter().zip(B.iter()).enumerate() {
        assert!(t.insert(hdr("A", i as u64 + 1, *a)));
        assert!(t.insert(hdr("B", i as u64 + 1, *b)));
    }
    t.refresh_best();
    t
}

#[test]
fn branches_that_overtake_each_other_are_never_mixed() {
    let t = two_branches();
    assert_eq!(t.len(), 12); // nothing is thrown away

    // The heaviest tip is A6 (60 > 50): the path is exactly branch A.
    let path = t.best_path();
    assert_connected(&path);
    assert_eq!(hashes(&path), ["A1", "A2", "A3", "A4", "A5", "A6"]);

    // The downloader looks headers up by height: one branch, at every height.
    for h in 1..=6u64 {
        let b = t.path_at_height(h).unwrap();
        assert!(b.hash.starts_with('A'), "height {} came from {}", h, b.hash);
        if h > 1 {
            assert_eq!(b.previous_hash, t.path_at_height(h - 1).unwrap().hash);
        }
    }
    assert!(t.path_at_height(0).is_none());
    assert!(t.path_at_height(7).is_none());
    assert_eq!(t.path_tip().unwrap().hash, "A6");
}

#[test]
fn the_lead_can_change_back_and_forth_and_the_path_stays_connected() {
    let mut t = two_branches();

    // B grows by one block with a lot of work: 50 + 40 = 90 > 60. B takes the
    // lead at the TOP while A still has more work at heights 3-6.
    assert!(t.insert(hdr("B", 7, 90)));
    t.refresh_best();
    let path = t.best_path();
    assert_connected(&path);
    assert_eq!(hashes(&path), ["B1", "B2", "B3", "B4", "B5", "B6", "B7"]);

    // A answers with a heavier block: 60 + 50 = 110 > 90. Back to A.
    assert!(t.insert(hdr("A", 7, 110)));
    t.refresh_best();
    let path = t.best_path();
    assert_connected(&path);
    assert_eq!(hashes(&path), ["A1", "A2", "A3", "A4", "A5", "A6", "A7"]);

    // A longer but lighter extension of B does not take the lead.
    assert!(t.insert(hdr("B", 8, 100)));
    assert!(t.insert(hdr("B", 9, 105)));
    t.refresh_best();
    assert_eq!(t.path_tip().unwrap().hash, "A7");
    assert_connected(&t.best_path());
}

#[test]
fn extending_the_best_branch_adds_only_the_new_headers() {
    let mut t = HeaderTree::new();
    for i in 1..=3u64 {
        t.insert(hdr("A", i, 10 * i as u128));
    }
    t.refresh_best();
    assert_eq!(hashes(&t.best_path()), ["A1", "A2", "A3"]);
    // Two more arrive in one batch: the path grows, nothing before changes.
    t.insert(hdr("A", 4, 40));
    t.insert(hdr("A", 5, 50));
    t.refresh_best();
    let path = t.best_path();
    assert_connected(&path);
    assert_eq!(hashes(&path), ["A1", "A2", "A3", "A4", "A5"]);
}

#[test]
fn a_known_header_is_not_added_twice_and_a_tie_keeps_the_first_branch() {
    let mut t = HeaderTree::new();
    assert!(t.insert(hdr("A", 1, 10)));
    assert!(!t.insert(hdr("A", 1, 10)));
    assert!(t.insert(hdr("B", 1, 10))); // same work: the branch seen first stays
    t.refresh_best();
    assert_eq!(t.path_tip().unwrap().hash, "A1");
    assert!(t.contains("B1"));
    assert!(t.get("B1").is_some());
}

#[test]
fn an_empty_tree_has_no_path() {
    let mut t = HeaderTree::new();
    t.refresh_best();
    assert!(t.is_empty());
    assert!(t.path_is_empty());
    assert!(t.path_tip().is_none());
    assert!(t.path_at_height(1).is_none());
    assert!(t.best_path().is_empty());
}

// ------------------------------------------------------------ capacity limit

use xepay::p2p::header_tree::Admit;

/// "Our chain" for the tests of the old, root-based branches: the block "root"
/// at height 0 and, if `upto` > 0, the blocks `<branch>1..=<branch><upto>`.
fn chain_of(branch: &'static str, upto: u64) -> impl Fn(u64, &str) -> bool {
    move |h, hash| {
        (h == 0 && hash == "root")
            || ((1..=upto).contains(&h) && hash == format!("{}{}", branch, h))
    }
}

/// A straight branch `name`1..=`name`n with 10 work per header (header 1 hangs
/// off the common block "root", which is at height 0).
fn branch(name: &str, n: u64) -> Vec<Block> {
    (1..=n).map(|i| hdr(name, i, i as u128 * 10)).collect()
}

/// Insert a connected batch the way the node does: stop at the first refusal.
fn feed(
    t: &mut HeaderTree,
    batch: Vec<Block>,
    max: usize,
    in_chain: &dyn Fn(u64, &str) -> bool,
) -> (usize, Option<Admit>) {
    let mut added = 0;
    for h in batch {
        match t.insert_bounded(h, max, in_chain) {
            Admit::Added => added += 1,
            Admit::Known => {}
            other => return (added, Some(other)),
        }
    }
    (added, None)
}

#[test]
fn the_tree_can_be_filled_exactly_to_its_capacity() {
    let mut t = HeaderTree::new();
    let (added, stop) = feed(&mut t, branch("A", 10), 10, &chain_of("A", 0));
    assert_eq!((added, stop), (10, None));
    assert_eq!(t.len(), 10);
    t.refresh_best();
    assert_connected(&t.best_path());
}

#[test]
fn a_batch_larger_than_the_room_left_is_cut_at_the_capacity() {
    let mut t = HeaderTree::new();
    let none = chain_of("A", 0);
    feed(&mut t, branch("A", 6), 10, &none);
    t.refresh_best();
    // 8 more headers of the same branch, but only 4 places are free, and
    // nothing can be pruned (all are the ancestry of the best branch).
    let more: Vec<Block> = (7..=14).map(|i| hdr("A", i, i as u128 * 10)).collect();
    let (added, stop) = feed(&mut t, more, 10, &none);
    assert_eq!(added, 4);
    assert_eq!(stop, Some(Admit::Full));
    assert_eq!(t.len(), 10); // never above the capacity
    t.refresh_best();
    let path = t.best_path();
    assert_connected(&path);
    assert_eq!(path.len(), 10);
    assert_eq!(path.last().unwrap().hash, "A10");
}

/// Every stored header has its parent stored or on our chain, the tree never
/// holds more than `max` headers, and the best path is one connected chain that
/// `path_at_height` agrees with. Call `refresh_best` first.
fn assert_consistent(t: &HeaderTree, max: usize, in_chain: &dyn Fn(u64, &str) -> bool) {
    assert!(
        t.len() <= max,
        "{} headers, the capacity is {}",
        t.len(),
        max
    );
    for b in t.all_headers() {
        let parent_ok = t.contains(&b.previous_hash)
            || (b.index > 0 && in_chain(b.index - 1, &b.previous_hash));
        assert!(parent_ok, "{} lost its parent {}", b.hash, b.previous_hash);
    }
    let path = t.best_path();
    for w in path.windows(2) {
        assert_eq!(w[1].previous_hash, w[0].hash);
        assert_eq!(w[1].index, w[0].index + 1);
    }
    for b in &path {
        assert_eq!(
            t.path_at_height(b.index).map(|x| x.hash.clone()),
            Some(b.hash.clone())
        );
    }
    assert_eq!(
        t.path_tip().map(|b| b.hash.clone()),
        path.last().map(|b| b.hash.clone())
    );
}

#[test]
fn a_competitor_with_more_work_gets_into_a_tree_full_of_the_best_branch() {
    let none = chain_of("A", 0);
    let mut t = HeaderTree::new();
    feed(&mut t, branch("A", 10), 10, &none); // work 10..100, the whole tree
    t.refresh_best();
    assert_eq!(t.len(), 10);

    // B has more work in the end (30..150) but its first headers have less than
    // A's tip. It must get in all the same: the newest headers of A make room.
    let comp: Vec<Block> = (1..=5).map(|i| hdr("B", i, i as u128 * 30)).collect();
    let (added, stop) = feed(&mut t, comp, 10, &none);
    assert_eq!((added, stop), (5, None));
    t.refresh_best();
    assert_consistent(&t, 10, &none);
    let path = t.best_path();
    assert_connected(&path);
    assert_eq!(hashes(&path), ["B1", "B2", "B3", "B4", "B5"]);
}

#[test]
fn a_competitor_with_less_work_is_stored_but_does_not_take_the_lead() {
    let none = chain_of("A", 0);
    let mut t = HeaderTree::new();
    feed(&mut t, branch("A", 10), 10, &none); // tip work 100
    t.refresh_best();
    let comp: Vec<Block> = (1..=5).map(|i| hdr("B", i, i as u128)).collect(); // 1..5
    let (added, stop) = feed(&mut t, comp, 10, &none);
    assert_eq!((added, stop), (5, None));
    t.refresh_best();
    assert_consistent(&t, 10, &none);
    for i in 1..=5 {
        assert!(t.contains(&format!("B{}", i)));
    }
    // A was trimmed at the top (A6..A10), but it is still the best branch: the
    // work of its dropped tip is held, B with 5 is nowhere near it.
    let path = t.best_path();
    assert_connected(&path);
    assert_eq!(hashes(&path), ["A1", "A2", "A3", "A4", "A5"]);

    // B goes on and passes the work A had (100): now B is the best branch.
    assert_eq!(t.insert_bounded(hdr("B", 6, 150), 10, &none), Admit::Added);
    t.refresh_best();
    assert_consistent(&t, 10, &none);
    let path = t.best_path();
    assert_connected(&path);
    assert_eq!(hashes(&path), ["B1", "B2", "B3", "B4", "B5", "B6"]);
}

#[test]
fn a_branch_that_only_shows_its_lead_after_several_headers_takes_it_then() {
    let none = chain_of("A", 0);
    let mut t = HeaderTree::new();
    feed(&mut t, branch("A", 10), 10, &none); // tip work 100
    t.refresh_best();
    let work = [5u128, 10, 20, 40, 120];
    for (i, w) in work.iter().enumerate() {
        let idx = i as u64 + 1;
        assert_eq!(t.insert_bounded(hdr("B", idx, *w), 10, &none), Admit::Added);
        t.refresh_best();
        assert_consistent(&t, 10, &none);
        let tip = t.path_tip().unwrap().hash.clone();
        if *w < 100 {
            assert!(
                tip.starts_with('A'),
                "B{} (work {}) led with {}",
                idx,
                w,
                tip
            );
        } else {
            assert_eq!(tip, "B5");
        }
    }
    assert_connected(&t.best_path());
}

#[test]
fn irrelevant_side_branches_go_before_the_best_branch_is_trimmed() {
    let none = chain_of("A", 0);
    let mut t = HeaderTree::new();
    feed(&mut t, branch("A", 6), 10, &none); // best, work 60
    let junk: Vec<Block> = (1..=4).map(|i| hdr("C", i, i as u128)).collect();
    feed(&mut t, junk, 10, &none); // light side branch: the tree is full
    t.refresh_best();
    assert_eq!(t.len(), 10);

    assert_eq!(t.insert_bounded(hdr("B", 1, 5), 10, &none), Admit::Added);
    t.refresh_best();
    assert_consistent(&t, 10, &none);
    for i in 1..=6 {
        assert!(t.contains(&format!("A{}", i)), "A{} was dropped", i);
    }
    assert!(
        !t.contains("C4"),
        "the newest header of the junk makes room"
    );
    assert!(t.contains("C1") && t.contains("B1"));
    // The best branch was not touched, so nothing is held for it.
    assert_eq!(hashes(&t.best_path()), ["A1", "A2", "A3", "A4", "A5", "A6"]);
    assert_eq!(t.path_tip().unwrap().chainwork, 60);
}

#[test]
fn a_disconnected_header_does_not_trim_the_best_branch() {
    let none = chain_of("A", 0);
    let mut t = HeaderTree::new();
    feed(&mut t, branch("A", 10), 10, &none);
    t.refresh_best();
    let before = hashes(&t.best_path());

    let orphan = hdr("X", 3, 9999); // parent "X2" is nowhere
    assert_eq!(t.insert_bounded(orphan, 10, &none), Admit::Disconnected);
    let mut wrong_height = hdr("Y", 1, 9999);
    wrong_height.index = 5; // its parent "root" is only on our chain at height 0
    assert_eq!(
        t.insert_bounded(wrong_height, 10, &none),
        Admit::Disconnected
    );

    t.refresh_best();
    assert_eq!(t.len(), 10);
    assert_eq!(hashes(&t.best_path()), before);
    assert_consistent(&t, 10, &none);
}

#[test]
fn headers_of_our_own_chain_make_room_and_syncing_goes_on() {
    let mut t = HeaderTree::new();
    feed(&mut t, branch("A", 10), 10, &chain_of("A", 0));
    t.refresh_best();
    // Our chain has caught up to A6: the headers A1..A6 are blocks we hold.
    let ours = chain_of("A", 6);
    let more: Vec<Block> = (11..=14).map(|i| hdr("A", i, i as u128 * 10)).collect();
    let (added, stop) = feed(&mut t, more, 10, &ours);
    assert_eq!((added, stop), (4, None));
    assert!(t.len() <= 10);
    t.refresh_best();
    let path = t.best_path();
    for w in path.windows(2) {
        assert_eq!(w[1].previous_hash, w[0].hash);
    }
    assert_eq!(path.last().unwrap().hash, "A14");
    for h in 7..=14u64 {
        assert!(t.path_at_height(h).is_some(), "height {} is missing", h);
    }
    assert!(t.path_at_height(3).is_none());
}

#[test]
fn side_branches_are_pruned_before_the_best_branch() {
    let mut t = HeaderTree::new();
    let none = chain_of("A", 0);
    feed(&mut t, branch("A", 6), 12, &none);
    feed(&mut t, branch("B", 4), 12, &none); // lighter side branch: 6 + 4 = 10
    feed(&mut t, branch("C", 2), 12, &none); // 12 headers: full
    t.refresh_best();
    assert_eq!(t.len(), 12);
    assert_eq!(hashes(&t.best_path()), ["A1", "A2", "A3", "A4", "A5", "A6"]);

    let more: Vec<Block> = (7..=8).map(|i| hdr("A", i, i as u128 * 10)).collect();
    let (added, stop) = feed(&mut t, more, 12, &none);
    assert_eq!((added, stop), (2, None));
    assert!(t.len() <= 12);
    t.refresh_best();
    let path = t.best_path();
    assert_connected(&path);
    assert_eq!(path.len(), 8); // the best branch lost nothing
    for h in ["B1", "B2", "B3", "B4", "C1", "C2"] {
        if let Some(b) = t.get(h) {
            let p = &b.previous_hash;
            assert!(p == "root" || t.contains(p), "{} lost its parent {}", h, p);
        }
    }
}

#[test]
fn pruning_never_changes_what_the_best_branch_is() {
    let mut t = two_branches(); // A is the heavier branch, 12 headers
    let best = hashes(&t.best_path());
    let none = chain_of("A", 0);
    let removed = t.prune_to(7, &none);
    assert_eq!(removed, 5);
    assert_eq!(t.len(), 7);
    assert_eq!(hashes(&t.best_path()), best);
    assert_eq!(t.prune_to(100, &none), 0);
    // Even a target that cannot be reached keeps the best branch.
    t.prune_to(0, &none);
    assert_eq!(hashes(&t.best_path()), best);
    assert_eq!(t.len(), 6);
}

// ------------------------------------- forks below our tip, rejected headers

/// Our chain: blocks `c0..=c100`.
fn our_chain(h: u64, hash: &str) -> bool {
    h <= 100 && hash == format!("c{}", h)
}

/// A header of branch `name` at `idx` whose parent is `parent`.
fn fork_hdr(name: &str, idx: u64, parent: &str, work: u128) -> Block {
    let mut b = Block::genesis();
    b.index = idx;
    b.hash = format!("{}{}", name, idx);
    b.previous_hash = parent.to_string();
    b.chainwork = work;
    b.transactions.clear();
    b
}

/// The fork "F" off our block c90 with the headers F91..=F(top); it carries more
/// work than anything else (work 1000 + height).
fn heavy_fork(top: u64) -> Vec<Block> {
    (91..=top)
        .map(|i| {
            let parent = if i == 91 {
                "c90".to_string()
            } else {
                format!("F{}", i - 1)
            };
            fork_hdr("F", i, &parent, 1000 + i as u128)
        })
        .collect()
}

/// A light side branch "S" off our block c95: S96..=S(top).
fn side_branch(top: u64) -> Vec<Block> {
    (96..=top)
        .map(|i| {
            let parent = if i == 96 {
                "c95".to_string()
            } else {
                format!("S{}", i - 1)
            };
            fork_hdr("S", i, &parent, i as u128)
        })
        .collect()
}

fn assert_fork_intact(t: &HeaderTree, top: u64) {
    for i in 91..=top {
        assert!(t.contains(&format!("F{}", i)), "F{} was dropped", i);
    }
    let path = t.best_path();
    assert_eq!(path.first().unwrap().hash, "F91");
    assert_eq!(path.first().unwrap().previous_hash, "c90");
    assert_eq!(path.last().unwrap().hash, format!("F{}", top));
    for w in path.windows(2) {
        assert_eq!(w[1].previous_hash, w[0].hash);
        assert_eq!(w[1].index, w[0].index + 1);
    }
    for i in 91..=top {
        assert_eq!(t.path_at_height(i).unwrap().hash, format!("F{}", i));
    }
}

#[test]
fn a_heavier_fork_below_our_tip_keeps_its_ancestry_when_the_tree_is_full() {
    // Our chain is at height 100. The fork leaves it at 90 and has the headers
    // 91..=110, so the headers 91..=100 are at or below our height.
    let mut t = HeaderTree::new();
    let (a, stop) = feed(&mut t, heavy_fork(110), 30, &our_chain);
    assert_eq!((a, stop), (20, None));
    let (a, stop) = feed(&mut t, side_branch(103), 30, &our_chain); // 8 more
    assert_eq!((a, stop), (8, None));
    // Two stale headers, also connected to our chain: the tree is full.
    assert_eq!(
        t.insert_bounded(fork_hdr("J", 80, "c79", 5), 30, &our_chain),
        Admit::Added
    );
    assert_eq!(
        t.insert_bounded(fork_hdr("K", 81, "c80", 5), 30, &our_chain),
        Admit::Added
    );
    t.refresh_best();
    assert_eq!(t.len(), 30);

    // The fork goes on: the tree has to make room, from the junk only.
    let more: Vec<Block> = (111..=114)
        .map(|i| fork_hdr("F", i, &format!("F{}", i - 1), 1000 + i as u128))
        .collect();
    let (added, stop) = feed(&mut t, more, 30, &our_chain);
    assert_eq!((added, stop), (4, None));
    assert!(t.len() <= 30);
    t.refresh_best();
    assert_fork_intact(&t, 114);
}

#[test]
fn old_forks_are_dropped_without_touching_the_best_branch() {
    let mut t = HeaderTree::new();
    feed(&mut t, heavy_fork(110), 100, &our_chain);
    feed(&mut t, side_branch(110), 100, &our_chain);
    t.refresh_best();
    assert_eq!(t.len(), 20 + 15);
    // Ask for the smallest tree possible: everything that is not needed goes.
    t.prune_to(0, &our_chain);
    assert_eq!(t.len(), 20, "only the fork F91..F110 is needed");
    assert!(!t.contains("S96") && !t.contains("S110"));
    assert_fork_intact(&t, 110);
}

#[test]
fn headers_that_equal_blocks_of_our_chain_are_dropped_first() {
    let mut t = HeaderTree::new();
    // The tree holds c98..c100 as headers (our own blocks) and the heavy fork.
    for i in 98..=100u64 {
        // c98's parent c97 is on our chain; the others hang off the one before.
        let h = fork_hdr("c", i, &format!("c{}", i - 1), i as u128);
        assert_eq!(t.insert_bounded(h, 100, &our_chain), Admit::Added);
    }
    feed(&mut t, heavy_fork(105), 100, &our_chain);
    t.refresh_best();
    assert_eq!(t.len(), 3 + 15);
    t.prune_to(15, &our_chain);
    assert_eq!(t.len(), 15);
    assert!(!t.contains("c98") && !t.contains("c99") && !t.contains("c100"));
    assert_fork_intact(&t, 105);
}

#[test]
fn extending_the_best_tip_of_a_tree_full_of_its_ancestry_is_refused_unchanged() {
    // The whole tree is the heavy fork F91..F100, capacity 10, and the new
    // header is its child: there is nothing else to trade for the place (the
    // sync goes on as blocks are downloaded and their headers drop out).
    let mut t = HeaderTree::new();
    feed(&mut t, heavy_fork(100), 10, &our_chain);
    t.refresh_best();
    let next = fork_hdr("F", 101, "F100", 1101);
    assert_eq!(t.insert_bounded(next, 10, &our_chain), Admit::Full);
    assert_eq!(t.len(), 10);
    assert_fork_intact(&t, 100);
}

#[test]
fn a_disconnected_header_is_refused_without_pruning_anything() {
    let mut t = HeaderTree::new();
    feed(&mut t, heavy_fork(110), 30, &our_chain);
    feed(&mut t, side_branch(103), 30, &our_chain);
    t.insert_bounded(fork_hdr("J", 80, "c79", 5), 30, &our_chain);
    t.insert_bounded(fork_hdr("K", 81, "c80", 5), 30, &our_chain);
    t.refresh_best();
    assert_eq!(t.len(), 30); // full
    let before_best = hashes(&t.best_path());
    let mut before_all: Vec<String> = (91..=110).map(|i| format!("F{}", i)).collect();
    before_all.extend((96..=103).map(|i| format!("S{}", i)));
    before_all.extend(["J80".to_string(), "K81".to_string()]);

    // The parent "ghost" is neither stored nor on our chain; the tree is full,
    // yet nothing may be pruned for a header that cannot be stored anyway.
    let orphan = fork_hdr("X", 120, "ghost", 5000);
    assert_eq!(
        t.insert_bounded(orphan, 30, &our_chain),
        Admit::Disconnected
    );
    // A header at a height of our chain whose parent is NOT our block.
    let lie = fork_hdr("Y", 60, "not-c59", 1);
    assert_eq!(t.insert_bounded(lie, 30, &our_chain), Admit::Disconnected);

    assert_eq!(t.len(), 30);
    for h in &before_all {
        assert!(t.contains(h), "{} was dropped by a refused header", h);
    }
    assert_eq!(hashes(&t.best_path()), before_best);
    assert_fork_intact(&t, 110);

    // The next valid header is still accepted: junk makes room.
    let ok = fork_hdr("F", 111, "F110", 1111);
    assert_eq!(t.insert_bounded(ok, 30, &our_chain), Admit::Added);
    t.refresh_best();
    assert_fork_intact(&t, 111);
}

#[test]
fn a_batch_that_is_cut_in_the_middle_leaves_a_consistent_tree() {
    let mut t = HeaderTree::new();
    feed(&mut t, heavy_fork(100), 100, &our_chain);
    t.refresh_best();
    // F101, F102 connect; the third header of the batch points at a parent
    // that does not exist; the fourth would hang off it.
    let batch = vec![
        fork_hdr("F", 101, "F100", 1101),
        fork_hdr("F", 102, "F101", 1102),
        fork_hdr("G", 103, "missing", 1103),
        fork_hdr("G", 104, "G103", 1104),
    ];
    let (added, stop) = feed(&mut t, batch, 100, &our_chain);
    assert_eq!((added, stop), (2, Some(Admit::Disconnected)));
    assert!(!t.contains("G103") && !t.contains("G104"));
    t.refresh_best();
    assert_fork_intact(&t, 102);
}

#[test]
fn a_growing_branch_is_not_pruned_away_while_it_is_being_stored() {
    // The tree holds the start of the heavy fork and a lot of light junk, and
    // it is full. The fork goes on in one batch: the junk makes room for it,
    // and the fork's own earlier headers are never dropped for its later ones.
    let mut t = HeaderTree::new();
    let mut fork = heavy_fork(105); // F91..F105
    let rest = fork.split_off(5); // fork = F91..F95, rest = F96..F105
    feed(&mut t, fork, 20, &our_chain);
    feed(&mut t, side_branch(110), 20, &our_chain); // S96..S110 = 15, full
    t.refresh_best();
    assert_eq!(t.len(), 20);

    let (added, stop) = feed(&mut t, rest, 20, &our_chain);
    assert_eq!((added, stop), (10, None));
    assert!(t.len() <= 20);
    t.refresh_best();
    assert_fork_intact(&t, 105);
}

#[test]
fn a_fork_below_our_tip_gets_into_a_tree_full_of_a_lighter_branch() {
    // Our chain is at 100. The tree is full of S96..S115, a light branch that
    // leaves our chain at 95. A heavier fork leaves it at 90.
    let mut t = HeaderTree::new();
    feed(&mut t, side_branch(115), 20, &our_chain);
    t.refresh_best();
    assert_eq!(t.len(), 20);
    let (added, stop) = feed(&mut t, heavy_fork(100), 20, &our_chain);
    assert_eq!((added, stop), (10, None));
    t.refresh_best();
    assert_consistent(&t, 20, &our_chain);
    assert_fork_intact(&t, 100);
}

#[test]
fn the_tree_stays_consistent_and_bounded_whatever_arrives() {
    // A deterministic mix of branches off our chain and off each other; many
    // parents have been dropped by the time a child shows up (Disconnected).
    let max = 24usize;
    let mut t = HeaderTree::new();
    let mut known: Vec<(String, u64, u128)> = (80..=100u64)
        .map(|k| (format!("c{}", k), k, k as u128 * 5))
        .collect();
    let mut x: u64 = 12345;
    let mut next = move || {
        x = x
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        (x >> 33) as usize
    };
    for n in 0..600u64 {
        let (ph, pi, pw) = known[next() % known.len()].clone();
        let work = pw + 1 + (next() % 10) as u128;
        let mut h = fork_hdr("n", n, &ph, work);
        h.index = pi + 1;
        let hash = h.hash.clone();
        let idx = h.index;
        match t.insert_bounded(h, max, &our_chain) {
            Admit::Added => known.push((hash, idx, work)),
            Admit::Known | Admit::Full | Admit::Disconnected => {}
        }
        t.refresh_best();
        assert_consistent(&t, max, &our_chain);
    }
    assert!(!t.is_empty());
}

#[test]
fn the_download_starts_where_the_best_branch_leaves_our_chain() {
    // A fork that leaves our chain at 90 (our tip is 100): its first block that
    // we do not hold is 91, which is BELOW our height.
    let mut t = HeaderTree::new();
    feed(&mut t, heavy_fork(110), 100, &our_chain);
    t.refresh_best();
    assert_eq!(t.first_missing_height(&our_chain), Some(91));

    // A branch that extends our own tip: the first missing block is 101, and
    // the headers of our own blocks that the path starts with do not count.
    let mut t = HeaderTree::new();
    for i in 98..=100u64 {
        let h = fork_hdr("c", i, &format!("c{}", i - 1), i as u128);
        assert_eq!(t.insert_bounded(h, 100, &our_chain), Admit::Added);
    }
    assert_eq!(
        t.insert_bounded(fork_hdr("n", 101, "c100", 101), 100, &our_chain),
        Admit::Added
    );
    t.refresh_best();
    assert_eq!(t.first_missing_height(&our_chain), Some(101));
    assert_eq!(HeaderTree::new().first_missing_height(&our_chain), None);
}

#[test]
fn headers_of_downloaded_blocks_can_be_dropped_on_their_own() {
    let mut t = HeaderTree::new();
    for i in 98..=100u64 {
        let h = fork_hdr("c", i, &format!("c{}", i - 1), i as u128);
        t.insert_bounded(h, 100, &our_chain);
    }
    t.insert_bounded(fork_hdr("n", 101, "c100", 101), 100, &our_chain);
    t.insert_bounded(fork_hdr("S", 96, "c95", 1), 100, &our_chain); // a side branch
    t.refresh_best();
    assert_eq!(t.len(), 5);
    assert_eq!(t.drop_chain_headers(&our_chain), 3); // c98, c99, c100
    assert_eq!(t.len(), 2);
    assert!(t.contains("n101") && t.contains("S96"));
    t.refresh_best();
    assert_consistent(&t, 100, &our_chain);
}
