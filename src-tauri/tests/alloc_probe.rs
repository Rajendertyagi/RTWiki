//! Phase 1 mimalloc benchmark probe (plan §3.6, task 13). IGNORED by default.
//!
//! Measures this process's Private Working Set (the owner-locked GATING
//! metric) and Private Commit (reference) via `GetProcessMemoryInfo`
//! (`PROCESS_MEMORY_COUNTERS_EX2`) at three states:
//!   1. `idle`           — at test start, before the workload
//!   2. `after_workload` — right after a heavy synthetic document-import
//!                         workload (large allocations + parse-like churn),
//!                         with every buffer dropped
//!   3. `after_settle`   — after a short idle settle (2 s)
//!
//! Run in release mode twice and compare the same three states:
//!   cargo test --release --test alloc_probe -- --ignored --nocapture
//!   cargo test --release --features mimalloc-alloc --test alloc_probe -- --ignored --nocapture
//!
//! Keep mimalloc ONLY on a measured Private Working Set win after settle;
//! otherwise ship the default Windows heap. Numbers are printed, never
//! asserted — this probe is evidence for a human decision, not a gate.

use std::ffi::c_void;
use std::time::Duration;

#[repr(C)]
struct ProcessMemoryCountersEx2 {
    cb: u32,
    page_fault_count: u32,
    peak_working_set_size: usize,
    working_set_size: usize,
    quota_peak_paged_pool_usage: usize,
    quota_paged_pool_usage: usize,
    quota_peak_non_paged_pool_usage: usize,
    quota_non_paged_pool_usage: usize,
    page_file_usage: usize,
    peak_page_file_usage: usize,
    private_page_count: usize,
    private_working_set_size: usize,
    shared_working_set_size: usize,
}

#[link(name = "psapi")]
extern "system" {
    fn GetProcessMemoryInfo(
        process: *mut c_void,
        counters: *mut ProcessMemoryCountersEx2,
        cb: u32,
    ) -> i32;
}

extern "system" {
    fn GetCurrentProcess() -> *mut c_void;
}

/// (private_working_set_bytes, private_commit_bytes) for this process.
fn process_memory() -> (u64, u64) {
    let mut counters = ProcessMemoryCountersEx2 {
        cb: std::mem::size_of::<ProcessMemoryCountersEx2>() as u32,
        page_fault_count: 0,
        peak_working_set_size: 0,
        working_set_size: 0,
        quota_peak_paged_pool_usage: 0,
        quota_paged_pool_usage: 0,
        quota_peak_non_paged_pool_usage: 0,
        quota_non_paged_pool_usage: 0,
        page_file_usage: 0,
        peak_page_file_usage: 0,
        private_page_count: 0,
        private_working_set_size: 0,
        shared_working_set_size: 0,
    };
    let ok = unsafe { GetProcessMemoryInfo(GetCurrentProcess(), &mut counters, counters.cb) };
    assert_ne!(ok, 0, "GetProcessMemoryInfo failed");
    (
        counters.private_working_set_size as u64,
        counters.private_page_count as u64,
    )
}

fn report(label: &str) {
    let (private_ws, private_commit) = process_memory();
    println!(
        "ALLOC_PROBE {label} private_working_set={private_ws} private_commit={private_commit}"
    );
}

/// Touch every page of `buf` with a cheap pattern and return a checksum the
/// optimiser cannot elide.
fn touch_and_checksum(buf: &mut [u8], seed: u64) -> u64 {
    let mut state = seed ^ 0x9e37_79b9_7f4a_7c15;
    for (i, byte) in buf.iter_mut().enumerate() {
        state ^= (i as u64).wrapping_mul(0x100_0000_01b3);
        state = state.rotate_left(13);
        *byte = (state & 0xff) as u8;
    }
    let mut sum: u64 = 0;
    for &byte in buf.iter() {
        sum = sum.wrapping_add(byte as u64);
    }
    std::hint::black_box(sum)
}

/// Tiny xorshift64* for deterministic varied allocation sizes.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        x.wrapping_mul(0x2545_f491_4f6c_dd1d)
    }
}

/// Heavy synthetic document-import workload: many segment-sized allocations
/// (1–64 KiB blocks and strings, like parser buffers and AST nodes), held,
/// then half dropped and replaced to fragment the heap, then everything
/// dropped. Large single blocks are deliberately avoided: they bypass heap
/// segments via VirtualAlloc and would measure nothing about retention.
fn import_workload() -> u64 {
    let mut rng = Rng(0x853c_49e6_748f_ea9b);
    let mut checksum: u64 = 0;

    // Phase A: hold ~20k varied blocks (~300 MiB touched).
    let mut blocks: Vec<Vec<u8>> = Vec::with_capacity(20_000);
    for _ in 0..20_000 {
        let size = 1024 + ((rng.next() % 64) * 1024) as usize;
        let mut buf = vec![0u8; size];
        checksum ^= touch_and_checksum(&mut buf, rng.next());
        blocks.push(buf);
    }
    // Parse-like strings held alongside.
    let mut texts: Vec<String> = Vec::with_capacity(5_000);
    for i in 0..5_000u64 {
        let mut s = String::with_capacity(8192);
        for n in 0..2048u64 {
            s.push(char::from_digit(((i + n) % 10) as u32, 10).unwrap());
        }
        checksum ^= s.len() as u64;
        texts.push(s);
    }

    // Phase B: fragment — drop every second block, allocate replacements of
    // different sizes, churn a few rounds, then drop everything.
    let mut i = 0;
    while i < blocks.len() {
        blocks.remove(i);
        i += 1;
    }
    for _ in 0..10_000 {
        let size = 512 + ((rng.next() % 96) * 512) as usize;
        let mut buf = vec![0u8; size];
        checksum ^= touch_and_checksum(&mut buf, rng.next());
        blocks.push(buf);
    }
    for _round in 0..30 {
        let mut churn: Vec<Vec<u8>> = Vec::with_capacity(2_000);
        for _ in 0..2_000 {
            let size = 1024 + ((rng.next() % 48) * 1024) as usize;
            let mut buf = vec![0u8; size];
            checksum ^= touch_and_checksum(&mut buf, rng.next());
            churn.push(buf);
        }
        // churn drops here, each round.
    }
    // `blocks` and `texts` drop here.
    checksum
}

#[test]
#[ignore = "alloc probe: run explicitly in release, with and without --features mimalloc-alloc"]
fn alloc_probe_private_working_set() {
    // Reference the library so the test binary links it (and therefore its
    // cfg-gated global allocator) exactly like the production binary.
    let _ = rtwiki_lib::spike::SPIKE_DEFAULT_PORT;

    report("idle");

    let checksum = import_workload();
    println!("ALLOC_PROBE workload_checksum={checksum}");

    report("after_workload");

    std::thread::sleep(Duration::from_secs(2));
    report("after_settle");

    // Fairness check for mimalloc's delayed purge: measure again after a
    // longer idle (~15 s total). The default heap is already at its floor;
    // this only gives mimalloc time to return retained pages.
    std::thread::sleep(Duration::from_secs(13));
    report("after_settle_long");
}
