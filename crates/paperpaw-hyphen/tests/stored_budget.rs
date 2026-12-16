//! Measures the shipped tables for the reader's memory and read budget.
//! Run `cargo test -p paperpaw-hyphen --features kernel --test stored_budget
//! -- --nocapture` to see the table.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::print_stdout,
    reason = "tests panic on purpose when something is wrong"
)]

mod common;

use common::{Mem, Rng, Shipped, shipped};
use paperpaw_hyphen::{
    MAX_BLOCK_BYTES, MAX_EXCEPTION_BYTES, OpenError, StoredPatterns, check_source,
};

/// Short words (one or two pattern keys, 4 to 14 letters): a stand-in for
/// running text, which has no shipped sample in every language.
fn text_words(set: &Shipped, count: usize, seed: u64) -> Vec<String> {
    let mut rng = Rng(seed | 1);
    let mut out = Vec::new();
    let all = common::words(set, 20_000, seed);
    while out.len() < count {
        let w = &all[rng.below(all.len())];
        if (4..=14).contains(&w.chars().count()) && w.chars().all(char::is_lowercase) {
            out.push(w.clone());
        }
    }
    out
}

fn reads_for(reader: &mut StoredPatterns<Mem>, words: &[String]) -> u64 {
    let before = reader.reads();
    for w in words {
        reader.hyphenate(w, &mut |_| ());
    }
    reader.reads() - before
}

/// Run the same workload as the report below. With only a filter these
/// tables averaged over six and nine reads per word respectively.
#[test]
fn common_short_patterns_save_reads_within_the_heap_budget() {
    for set in shipped() {
        let (reads_per_word, bytes) = match set.name {
            "hyphenation" => (5, 8800),
            "ru" => (7, 15200),
            _ => continue,
        };
        let words = text_words(&set, 300 * 20, 5);
        let mut reader = StoredPatterns::open(Mem::new(set.table), 0, 8).unwrap();
        let reads = reads_for(&mut reader, &words);
        assert!(
            reads < reads_per_word * words.len() as u64,
            "{} {reads}",
            set.name
        );
        assert!(
            reader.heap_bytes() <= bytes,
            "{} {}",
            set.name,
            reader.heap_bytes()
        );
    }
}

#[test]
fn budget_table() {
    println!(
        "{:>3} {:>7} {:>6} {:>5} {:>6} {:>5} {:>5} | {:>6} {:>6} | cache 4: cold/warm reads per page, worst word | cache 8: cold/warm, worst",
        "set", "file", "index", "exc", "blocks", "maxb", "avgb", "heap4", "heap8"
    );
    for set in shipped() {
        let mut src = Mem::new(set.table.clone());
        let mut scratch = [0u8; 512];
        let layout = check_source(&mut src, &mut scratch).unwrap();
        let blocks = (layout.blocks as usize).max(1);
        let patterns = u64::from(layout.exceptions_at) - layout.entries_at();
        assert!(
            (layout.largest_block as usize) <= MAX_BLOCK_BYTES as usize
                && u64::from(layout.exceptions_len) as usize <= MAX_EXCEPTION_BYTES as usize
        );
        print!(
            "{:>3} {:>7} {:>6} {:>5} {:>6} {:>5} {:>5}",
            set.name,
            layout.table_len(),
            layout.entries_at(),
            u64::from(layout.exceptions_len),
            (layout.blocks as usize),
            (layout.largest_block as usize),
            patterns / blocks as u64,
        );
        let words = text_words(&set, 300 * 22, 5);
        let mut cells = Vec::new();
        let mut heaps = Vec::new();
        for cache in [4, 8] {
            let mut reader = StoredPatterns::open(Mem::new(set.table.clone()), 0, cache).unwrap();
            heaps.push(reader.heap_bytes());
            let mut cold = 0;
            for page in words.chunks(300).take(20) {
                let mut fresh =
                    StoredPatterns::open(Mem::new(set.table.clone()), 0, cache).unwrap();
                cold += reads_for(&mut fresh, page);
            }
            // Warm: the reader has seen the previous 20 pages.
            let mut warm = 0;
            reads_for(&mut reader, &words[..300 * 2]);
            for page in words.chunks(300).skip(2).take(20) {
                warm += reads_for(&mut reader, page);
            }
            let mut worst = 0;
            for w in &words[..2000] {
                worst = worst.max(reads_for(&mut reader, std::slice::from_ref(w)));
            }
            cells.push((cold / 20, warm / 20, worst));
        }
        println!(
            " | {:>6} {:>6} | {:>5}/{:>5} {:>4} | {:>5}/{:>5} {:>4}",
            heaps[0],
            heaps[1],
            cells[0].0,
            cells[0].1,
            cells[0].2,
            cells[1].0,
            cells[1].1,
            cells[1].2
        );
    }
}

/// The bound from the header is never below what a table takes opened,
/// the two largest shipped tables (`de` and `nb`) fit the SDK's budget of
/// 48 KiB for open tables together, and a budget below what it needs
/// refuses it before anything is kept.
#[test]
fn the_heap_bound_holds_for_every_shipped_table() {
    let mut bounds = Vec::new();
    for set in shipped() {
        let bound = StoredPatterns::heap_bound(&mut Mem::new(set.table.clone()), 4).unwrap();
        let reader = StoredPatterns::open(Mem::new(set.table.clone()), 0, 4).unwrap();
        let heap = reader.heap_bytes();
        println!("{:>3} heap {heap:>6} bound {bound:>6}", set.name);
        assert!(heap <= bound, "{}: {heap} > {bound}", set.name);
        bounds.push(bound);
        let refused = StoredPatterns::open_within(Mem::new(set.table.clone()), 0, 4, heap);
        assert!(
            matches!(refused, Err(OpenError::OverBudget { needed }) if needed > heap),
            "{}",
            set.name
        );
    }
    bounds.sort_unstable();
    let two: usize = bounds.iter().rev().take(2).sum();
    assert!(two <= 48 * 1024, "{two}");
}

/// What an open charges against its budget is what the reader holds once
/// opened, and the 512-byte scratch buffer of the opening: no more, so a
/// caller's budget is not spent on heap no table takes.
#[test]
fn an_open_charges_what_the_reader_holds() {
    for set in shipped() {
        let reader = StoredPatterns::open(Mem::new(set.table.clone()), 0, 4).unwrap();
        let heap = reader.heap_bytes();
        let Err(OpenError::OverBudget { needed }) =
            StoredPatterns::open_within(Mem::new(set.table.clone()), 0, 4, 0)
        else {
            panic!("{}: opened within no heap", set.name);
        };
        assert_eq!(needed, heap + 512, "{}", set.name);
    }
}
