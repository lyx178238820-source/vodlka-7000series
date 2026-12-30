//! In-place title CPU hot-path rewrites adapted from PengVIn (`rad:z2K8fticzSEZb5PF9YDFk2GHY3V3b`,
//! retail 1.0.2.1) and its cited upstream `larp-more-better`.
//!
//! All four sites are platform-independent x86-64 in-place patches (no detours or external
//! stubs), guarded by exact byte comparisons before `larp_loader::patch` writes them:
//! 1. `vic_MarkStreamingBitRaw` (`+0x4D9_EDF0`): read-before-lock (`test` before `lock or`)
//!    on the streaming residency bitset so cores avoid exclusive cache-line ownership when
//!    the bit is already set.
//! 2. `tupdate_prefetch` (`+0x4EE_A9A0`): drops a redundant `mov eax, eax` in the pre-render
//!    bucket claim loop to emit `prefetcht0 [rax+0x40]` for the next record.
//! 3. 2048-slot MPMC job queue pop (`+0x4D9_DA60`): adds `pause` backoff on lost CAS and
//!    unready-slot retries using trailing `int3` padding bytes.
//! 4. Job worker idle-before-both-polls (`+0x221_C381`): marks the worker idle before
//!    checking the linked queue and its own queue so an enqueue cannot miss an idle worker.
//!
//! Opt in with `LARP_TITLE_CPU_OPTS=1` (default off: on 7800X3D + Windows D3D12 hidden-desktop
//! A/B `r72` vs `r71`, the 4 patches raised steady 95th frame-delta jitter from 4.33 ms to
//! 5.59 ms and reduced same-draws average FPS from 30.19 to 29.72, so they are kept opt-in
//! for future re-evaluation while the verified default stays on our baseline).

const IMAGE_BLAKE3: &str = "b99f876b74d4a77f03af5f878223b27bd647b5c35a79d5decd9f716504239e93";

const STREAM_BIT_BLAKE3: &str = "c3c8c94dc718b100c53d7b577a05f3e390fde2e24e20468b07f0943c6ea1158c";

const STREAM_BIT_ORIGINAL: [u8; 96] = [
    0x81, 0xe2, 0xff, 0xff, 0xff, 0x0f, 0x81, 0xfa, 0xff, 0xff, 0xff, 0x0f, 0x74, 0x3c, 0x89, 0xd0,
    0x48, 0x69, 0xc0, 0xcd, 0x49, 0x49, 0x10, 0x49, 0x89, 0xc0, 0x48, 0xc1, 0xe8, 0x2a, 0x49, 0xc1,
    0xe8, 0x25, 0x45, 0x69, 0xc8, 0xf7, 0x01, 0x00, 0x00, 0x44, 0x29, 0xca, 0x41, 0xb9, 0x01, 0x00,
    0x00, 0x00, 0x48, 0x8d, 0x14, 0x92, 0xc4, 0x42, 0x39, 0xf7, 0xc1, 0x48, 0xc1, 0xe2, 0x05, 0x48,
    0x8b, 0x4c, 0x11, 0x58, 0xf0, 0x44, 0x09, 0x04, 0x81, 0xc3, 0x48, 0x8b, 0x81, 0x78, 0x76, 0x00,
    0x00, 0xf0, 0x81, 0x88, 0x48, 0x49, 0x10, 0x00, 0x00, 0x40, 0x00, 0x00, 0xc3, 0xcc, 0xcc, 0xcc,
];

const STREAM_BIT_TESTED: [u8; 96] = [
    0x81, 0xe2, 0xff, 0xff, 0xff, 0x0f, 0x81, 0xfa, 0xff, 0xff, 0xff, 0x0f, 0x74, 0x3e, 0x89, 0xd0,
    0x48, 0x69, 0xc0, 0xcd, 0x49, 0x49, 0x10, 0x49, 0x89, 0xc0, 0x48, 0xc1, 0xe8, 0x2a, 0x49, 0xc1,
    0xe8, 0x25, 0x45, 0x69, 0xc8, 0xf7, 0x01, 0x00, 0x00, 0x44, 0x29, 0xca, 0x45, 0x31, 0xc9, 0x45,
    0x0f, 0xab, 0xc1, 0x48, 0x8d, 0x14, 0x92, 0x48, 0xc1, 0xe2, 0x05, 0x48, 0x8b, 0x4c, 0x11, 0x58,
    0x44, 0x85, 0x0c, 0x81, 0x75, 0x05, 0xf0, 0x44, 0x09, 0x0c, 0x81, 0xc3, 0x48, 0x8b, 0x81, 0x78,
    0x76, 0x00, 0x00, 0xf0, 0x81, 0x88, 0x48, 0x49, 0x10, 0x00, 0x00, 0x40, 0x00, 0x00, 0xc3, 0xcc,
];

const BODY_AT: usize = 0x4ee_a9a0;
const BODY_BLAKE3: &str = "45f47cb8dab55d69db4cbedb32a0707c35425df3fa9306bf026103bbe8940e01";
const BODY: [u8; 205] = [
    0x41, 0x57, 0x41, 0x56, 0x41, 0x54, 0x56, 0x57, 0x53, 0x48, 0x83, 0xec, 0x28, 0xb8, 0x01, 0x00,
    0x00, 0x00, 0x8b, 0x3d, 0xdc, 0x3a, 0x8c, 0x02, 0x48, 0x8b, 0x1d, 0xa9, 0x37, 0x8c, 0x02, 0xf0,
    0x0f, 0xc1, 0x01, 0x3b, 0x41, 0x04, 0x0f, 0x83, 0x8f, 0x00, 0x00, 0x00, 0x48, 0x89, 0xce, 0x4c,
    0x8d, 0x35, 0xfa, 0xe8, 0x18, 0xfb, 0x4c, 0x8d, 0x3d, 0x03, 0x45, 0x1a, 0xfb, 0x4c, 0x8d, 0x25,
    0x8c, 0x00, 0x00, 0x00, 0xeb, 0x1d, 0x66, 0x2e, 0x0f, 0x1f, 0x84, 0x00, 0x00, 0x00, 0x00, 0x00,
    0xe8, 0xdb, 0xe8, 0x18, 0xfb, 0xb8, 0x01, 0x00, 0x00, 0x00, 0xf0, 0x0f, 0xc1, 0x06, 0x3b, 0x46,
    0x04, 0x73, 0x58, 0x89, 0xc0, 0x48, 0xc1, 0xe0, 0x05, 0xf6, 0x44, 0x03, 0x0c, 0x01, 0x74, 0x59,
    0x48, 0x8b, 0x14, 0x03, 0x48, 0x8b, 0x4a, 0x28, 0x48, 0x01, 0xd8, 0x41, 0x89, 0xf8, 0x4c, 0x8b,
    0x48, 0x10, 0x48, 0x8b, 0x01, 0x49, 0xc1, 0xe9, 0x08, 0x48, 0x8b, 0x40, 0x10, 0x4c, 0x39, 0xf0,
    0x74, 0xbe, 0x4c, 0x39, 0xf8, 0x74, 0x19, 0x4c, 0x39, 0xe0, 0x75, 0x1b, 0xe8, 0x2f, 0x00, 0x00,
    0x00, 0xeb, 0xb2, 0x66, 0x66, 0x66, 0x66, 0x2e, 0x0f, 0x1f, 0x84, 0x00, 0x00, 0x00, 0x00, 0x00,
    0xe8, 0x8b, 0x44, 0x1a, 0xfb, 0xeb, 0x9e, 0xff, 0xd0, 0xeb, 0x9a, 0x48, 0x83, 0xc4, 0x28, 0x5b,
    0x5f, 0x5e, 0x41, 0x5c, 0x41, 0x5e, 0x41, 0x5f, 0xc3, 0x31, 0xd2, 0xeb, 0xa7,
];
const RECORD: usize = 0x4ee_aa03 - BODY_AT;
const ABSENT: usize = 0x4ee_aa69 - BODY_AT;

const RECORD_PREFETCHED: [u8; 24] = [
    0x48, 0xc1, 0xe0, 0x05, // shl rax, 5
    0x48, 0x01, 0xd8, // add rax, rbx
    0x0f, 0x18, 0x48, 0x40, // prefetcht0 [rax+0x40]
    0xf6, 0x40, 0x0c, 0x01, // test byte [rax+0xc], 1
    0x74, 0x55, // je absent
    0x48, 0x8b, 0x10, // mov rdx, [rax]
    0x48, 0x8b, 0x4a, 0x28, // mov rcx, [rdx+0x28]
];
const ABSENT_PREFETCHED: [u8; 4] = [0x31, 0xd2, 0xeb, 0xaa]; // xor edx, edx; jmp 0x4EE_AA17

const MPMC_POP_AT: usize = 0x4D9_DA60;
const MPMC_POP: [u8; 80] = [
    0x8B, 0x41, 0x04, 0x41, 0x89, 0xC0, 0x89, 0xC2, 0x41, 0x81, 0xE0, 0xFF, 0x07, 0x00, 0x00, 0x8D,
    0x42, 0x01, 0x46, 0x8B, 0x4C, 0x81, 0x08, 0x41, 0x39, 0xC1, 0x75, 0x20, 0x89, 0xD0, 0xF0, 0x44,
    0x0F, 0xB1, 0x49, 0x04, 0x39, 0xC2, 0x75, 0xDB, 0x4A, 0x8B, 0x84, 0xC1, 0x08, 0x20, 0x00, 0x00,
    0x81, 0xC2, 0x00, 0x08, 0x00, 0x00, 0x42, 0x89, 0x54, 0x81, 0x08, 0xC3, 0x79, 0xC2, 0x31, 0xC0,
    0xC3, 0xCC, 0xCC, 0xCC, 0xCC, 0xCC, 0xCC, 0xCC, 0xCC, 0xCC, 0xCC, 0xCC, 0xCC, 0xCC, 0xCC, 0xCC,
];
const MPMC_POP_PAUSED: [u8; 80] = [
    0x8B, 0x41, 0x04, 0x41, 0x89, 0xC0, 0x89, 0xC2, 0x41, 0x81, 0xE0, 0xFF, 0x07, 0x00, 0x00, 0x8D,
    0x42, 0x01, 0x46, 0x8B, 0x4C, 0x81, 0x08, 0x41, 0x39, 0xC1, 0x75, 0x20, 0x89, 0xD0, 0xF0, 0x44,
    0x0F, 0xB1, 0x49, 0x04, 0x39, 0xC2, 0x75, 0x1A, 0x4A, 0x8B, 0x84, 0xC1, 0x08, 0x20, 0x00, 0x00,
    0x81, 0xC2, 0x00, 0x08, 0x00, 0x00, 0x42, 0x89, 0x54, 0x81, 0x08, 0xC3, 0x78, 0x08, 0xF3, 0x90,
    0xEB, 0xBE, 0xF3, 0x90, 0xEB, 0xBD, 0x31, 0xC0, 0xC3, 0xCC, 0xCC, 0xCC, 0xCC, 0xCC, 0xCC, 0xCC,
];

const JOB_IDLE_AT: usize = 0x221_C381;
const BEFORE_SLEEP: [u8; 51] = [
    0x48, 0x8b, 0x4f, 0x30, 0x48, 0x85, 0xc9, 0x74, 0x0e, 0xe8, 0x61, 0x16, 0xb8, 0x02,
    0x48, 0x85, 0xc0, 0x0f, 0x85, 0xd2, 0xfe, 0xff, 0xff, 0x31, 0xc0, 0x87, 0x46, 0x10,
    0x48, 0x89, 0xf9, 0xe8, 0x4b, 0x16, 0xb8, 0x02, 0x48, 0x85, 0xc0, 0x74, 0x0f,
    0x48, 0x89, 0xc3, 0xc7, 0x46, 0x10, 1, 0, 0, 0,
];
const IDLE_BEFORE_BOTH_POLLS: [u8; 28] = [
    0x31, 0xc0, 0x87, 0x46, 0x10,
    0x48, 0x8b, 0x4f, 0x30, 0x48, 0x85, 0xc9, 0x74, 0x0e, 0xe8, 0x5c, 0x16, 0xb8, 0x02,
    0x48, 0x85, 0xc0, 0x0f, 0x85, 0x0d, 0, 0, 0,
];

fn prefetched() -> [u8; 205] {
    let mut body = BODY;
    body[RECORD..RECORD + RECORD_PREFETCHED.len()].copy_from_slice(&RECORD_PREFETCHED);
    body[ABSENT..ABSENT + ABSENT_PREFETCHED.len()].copy_from_slice(&ABSENT_PREFETCHED);
    body
}

fn enabled() -> bool {
    std::env::var("LARP_TITLE_CPU_OPTS").is_ok_and(|v| {
        let v = v.trim();
        v == "1" || v.eq_ignore_ascii_case("on") || v.eq_ignore_ascii_case("true")
    })
}

/// Applies verified in-place CPU hot-path rewrites on retail 1.0.2.1 before `spawn_main`.
///
/// # Safety
/// `image` is mapped and no title code is executing yet.
pub unsafe fn install(blake3_hex: &str, base: usize) {
    if blake3_hex != IMAGE_BLAKE3 {
        tracing::info!(build = %blake3_hex, "pengvin_opts: non-retail build, skipped");
        return;
    }
    // 5. `g_frameheap` per-thread 8 KiB lock-free slice allocator + division-free LCM
    // (ported from PengVIn `spin_fixes.rs::frameheap` / `larp-more-better`, opt-in via
    // `LARP_FRAMEHEAP_FAST=1` after r74 A/B showed neutral-to-noisy jitter on 7800X3D).
    unsafe { frameheap::install(base); }

    if !enabled() {
        tracing::info!("pengvin_opts: LARP_TITLE_CPU_OPTS disabled (frameheap evaluated independently)");
        return;
    }

    let mut placed = 0u32;

    // 1. vic_MarkStreamingBitRaw read-before-lock
    let stream_ok = blake3::hash(&STREAM_BIT_ORIGINAL).to_hex().as_str() == STREAM_BIT_BLAKE3;
    if stream_ok {
        match unsafe {
            larp_loader::patch(base + 0x4d9_edf0, &STREAM_BIT_ORIGINAL, &STREAM_BIT_TESTED)
        } {
            Ok(()) => {
                placed += 1;
                tracing::info!("pengvin_opts: vic_MarkStreamingBitRaw read-before-lock placed (+0x4D9_EDF0)");
            }
            Err(e) => tracing::warn!(?e, "pengvin_opts: stream bit rewrite left as is (+0x4D9_EDF0)"),
        }
    } else {
        tracing::warn!("pengvin_opts: STREAM_BIT hash mismatch in self-check");
    }

    // 2. pre-render bucket claim loop prefetch
    let body = prefetched();
    if blake3::hash(&BODY).to_hex().as_str() == BODY_BLAKE3 {
        match unsafe { larp_loader::patch(base + BODY_AT, &BODY, &body) } {
            Ok(()) => {
                placed += 1;
                tracing::info!("pengvin_opts: pre-render bucket prefetch placed (+0x4EE_A9A0)");
            }
            Err(e) => tracing::warn!(?e, "pengvin_opts: tupdate prefetch left as is (+0x4EE_A9A0)"),
        }
    } else {
        tracing::warn!("pengvin_opts: BODY hash mismatch in self-check");
    }

    // 3. MPMC pop pause backoff
    match unsafe { larp_loader::patch(base + MPMC_POP_AT, &MPMC_POP, &MPMC_POP_PAUSED) } {
        Ok(()) => {
            placed += 1;
            tracing::info!("pengvin_opts: MPMC job pop pause backoff placed (+0x4D9_DA60)");
        }
        Err(e) => tracing::warn!(?e, "pengvin_opts: MPMC pop rewrite left as is (+0x4D9_DA60)"),
    }

    // 4. Mark job worker idle before both queue polls (verify full 51 bytes, patch 28-byte window)
    let full_match = unsafe {
        std::slice::from_raw_parts((base + JOB_IDLE_AT) as *const u8, BEFORE_SLEEP.len()) == BEFORE_SLEEP
    };
    if full_match {
        match unsafe {
            larp_loader::patch(base + JOB_IDLE_AT, &BEFORE_SLEEP[..28], &IDLE_BEFORE_BOTH_POLLS)
        } {
            Ok(()) => {
                placed += 1;
                tracing::info!("pengvin_opts: job worker idle-before-polls placed (+0x221_C381)");
            }
            Err(e) => tracing::warn!(?e, "pengvin_opts: job idle rewrite left as is (+0x221_C381)"),
        }
    } else {
        tracing::warn!("pengvin_opts: BEFORE_SLEEP bytes differ, job idle left as is");
    }

    tracing::info!(placed, "pengvin_opts: summary ({placed}/4 in-place title CPU opts placed)");
}

/// Advances the `g_frameheap` allocation epoch on every `frameheap_flip` so thread-local
/// 8 KiB slice cursors never cross frame boundaries.
pub fn frameheap_on_flip() {
    frameheap::on_flip();
}

mod frameheap {
    use std::cell::Cell;
    use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

    type Alloc = extern "system" fn(u64, u64, u64, u64, u64) -> u64;

    static ORIGINAL: AtomicUsize = AtomicUsize::new(0);
    static TABLES: [AtomicUsize; 5] = [const { AtomicUsize::new(0) }; 5];
    static EPOCH: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

    const FRAMEHEAP_AT: usize = 0x3_1E30;
    const FRAMEHEAP_ENTRY: [u8; 16] = [
        0x41, 0x57, 0x41, 0x56, 0x41, 0x55, 0x41, 0x54, 0x56, 0x57, 0x55, 0x53, 0x48, 0x83, 0xEC, 0x38,
    ];
    const FRAMEHEAP_LEAS: [(usize, [u8; 7], usize); 5] = [
        (0x3_1E45, [0x48, 0x8D, 0x15, 0x74, 0x67, 0x1D, 0x06], 0x620_85C0),
        (0x3_1EB2, [0x48, 0x8D, 0x0D, 0xE7, 0xC3, 0x77, 0x07], 0x77A_E2A0),
        (0x3_1EB9, [0x48, 0x8D, 0x35, 0x50, 0xC4, 0x77, 0x07], 0x77A_E310),
        (0x3_1ECE, [0x48, 0x8D, 0x0D, 0xFB, 0xC2, 0x77, 0x07], 0x77A_E1D0),
        (0x3_1EE0, [0x48, 0x8D, 0x05, 0x59, 0xC4, 0x77, 0x07], 0x77A_E340),
    ];
    const FRAMEHEAP_BUFFER_STRIDE: usize = 0x18;

    const PIECE: u32 = 8192;
    const SMALL: u32 = 1024;
    const HEAPS: usize = 6;

    #[derive(Clone, Copy, Debug)]
    struct Piece {
        epoch: u32,
        start: u32,
        end: u32,
    }

    thread_local! {
        static PIECES: [[Cell<Piece>; 2]; HEAPS] = const {
            [const { [const { Cell::new(Piece { epoch: 0, start: 0, end: 0 }) }; 2] }; HEAPS]
        };
    }

    impl Piece {
        #[inline(always)]
        fn take(&mut self, size: u32, reverse: bool, delta: u64, align: u64) -> Option<u32> {
            if reverse {
                let top = self.end.checked_sub(size)? & 0xFFFF_FF80;
                let placed = u32::try_from(align_down(u64::from(top), delta, align)).ok()?;
                if placed > top || placed < self.start {
                    return None;
                }
                self.end = placed;
                Some(placed)
            } else {
                let placed = u32::try_from(align_up(u64::from(self.start), delta, align)).ok()?;
                let end = placed.checked_add(size)?;
                if placed < self.start || end > self.end {
                    return None;
                }
                self.start = end;
                Some(placed)
            }
        }
    }

    fn enabled() -> bool {
        std::env::var("LARP_FRAMEHEAP_FAST").is_ok_and(|v| {
            let v = v.trim();
            v == "1" || v.eq_ignore_ascii_case("on") || v.eq_ignore_ascii_case("true")
        })
    }

    pub(super) fn on_flip() {
        EPOCH
            .store(EPOCH.load(Ordering::Relaxed).wrapping_add(1).max(1), Ordering::Release);
    }

    fn gcd(mut u: u64, mut v: u64) -> u64 {
        if u == 0 || v == 0 {
            return u | v;
        }
        let shift = (u | v).trailing_zeros();
        u >>= u.trailing_zeros();
        loop {
            v >>= v.trailing_zeros();
            if u > v {
                std::mem::swap(&mut u, &mut v);
            }
            v -= u;
            if v == 0 {
                return u << shift;
            }
        }
    }

    #[inline(always)]
    fn lcm(table: u64, caller: u64) -> Option<u64> {
        if table == 0 || caller == 0 {
            return None;
        }
        if table.is_power_of_two() && caller.is_power_of_two() && table.trailing_zeros() + caller.trailing_zeros() < 64 {
            return Some(table.max(caller));
        }
        if table == 0x30 && caller.is_power_of_two() && caller <= 1 << 57 {
            return Some(if caller <= 16 { 0x30 } else { caller * 3 });
        }
        let lcm = table.wrapping_mul(caller) / gcd(table, caller);
        (lcm != 0).then_some(lcm)
    }

    #[inline(always)]
    fn rem(x: u64, align: u64) -> u64 {
        if align.is_power_of_two() { x & (align - 1) } else { x % align }
    }

    #[inline(always)]
    fn align_up(off: u64, delta: u64, align: u64) -> u64 {
        let sum = delta.wrapping_add(off);
        if rem(sum, align) == 0 {
            off
        } else {
            align.wrapping_add(off).wrapping_sub(1).wrapping_sub(rem(align.wrapping_add(sum).wrapping_sub(1), align))
        }
    }

    #[inline(always)]
    fn align_down(off: u64, delta: u64, align: u64) -> u64 {
        off.wrapping_sub(rem(delta.wrapping_add(off), align))
    }

    fn bump(state: &AtomicU64, size: u32, reverse: bool, delta: u64, align: u64) -> Option<u32> {
        const MAX_OFFSET: u32 = i32::MAX as u32;
        if size > MAX_OFFSET || align == 0 || align > u64::from(MAX_OFFSET) {
            return None;
        }
        let mut seen = state.load(Ordering::Relaxed);
        loop {
            let fwd = seen as u32;
            let rev = (seen >> 32) as u32;
            if fwd > MAX_OFFSET || rev > MAX_OFFSET || fwd > rev {
                return None;
            }
            let (placed, next) = if reverse {
                let top = rev.checked_sub(size)? & 0xFFFF_FF80;
                let aligned = align_down(u64::from(top), delta, align);
                if aligned > u64::from(top) {
                    return None;
                }
                let placed = u32::try_from(aligned).ok()?;
                if placed < fwd || placed > rev {
                    return None;
                }
                (placed, u64::from(fwd) | (u64::from(placed) << 32))
            } else {
                let aligned = align_up(u64::from(fwd), delta, align);
                if aligned < u64::from(fwd) {
                    return None;
                }
                let placed = u32::try_from(aligned).ok()?;
                let end = placed.checked_add(size)?;
                if end > MAX_OFFSET || end > rev {
                    return None;
                }
                (placed, u64::from(end) | (u64::from(rev) << 32))
            };
            match state.compare_exchange_weak(seen, next, Ordering::AcqRel, Ordering::Relaxed) {
                Ok(_) => return Some(placed),
                Err(now) => {
                    std::hint::spin_loop();
                    seen = now;
                }
            }
        }
    }

    fn small(state: &AtomicU64, heap: usize, size: u32, reverse: bool, delta: u64, align: u64) -> Option<u32> {
        if size == 0 || size > SMALL || align > u64::from(SMALL) || heap >= HEAPS {
            return None;
        }
        let epoch = EPOCH.load(Ordering::Acquire);
        if epoch == 0 {
            return None;
        }
        PIECES
            .try_with(|pieces| {
                let slot = &pieces[heap][usize::from(reverse)];
                let mut piece = slot.get();
                if piece.epoch == epoch
                    && let Some(placed) = piece.take(size, reverse, delta, align)
                {
                    slot.set(piece);
                    return Some(placed);
                }
                let start = bump(state, PIECE, reverse, delta, 128)?;
                piece = Piece { epoch, start, end: start + PIECE };
                let placed = piece.take(size, reverse, delta, align);
                slot.set(piece);
                placed
            })
            .ok()
            .flatten()
    }

    #[cold]
    #[inline(never)]
    fn original(size: u64, reverse: u64, class: u64, align: u64, heap: u64) -> u64 {
        let original = unsafe { std::mem::transmute::<usize, Alloc>(ORIGINAL.load(Ordering::Acquire)) };
        original(size, reverse, class, align, heap)
    }

    extern "system" fn alloc(size: u64, reverse: u64, class: u64, align: u64, heap: u64) -> u64 {
        let table = |i: usize| TABLES[i].load(Ordering::Relaxed);
        let (aligns, bias, bases, buffers, states) = (table(0), table(1), table(2), table(3), table(4));
        let table = unsafe { *((aligns + (class as u32 as usize) * 8) as *const u64) };
        let Some(lcm) = lcm(table, align) else {
            return original(size, reverse, class, align, heap);
        };
        let heap_at = heap as u32 as usize;
        if heap_at >= HEAPS {
            return original(size, reverse, class, align, heap);
        }
        let (delta, heap_base, state) = unsafe {
            let bias = u64::from(*((bias + heap_at * 4) as *const u32));
            let heap_base = *((bases + heap_at * 8) as *const u64);
            let buffer = *((buffers + heap_at * FRAMEHEAP_BUFFER_STRIDE) as *const u64);
            let state = AtomicU64::from_ptr((states + heap_at * 8) as *mut u64);
            (bias.wrapping_add(heap_base).wrapping_sub(buffer), heap_base, state)
        };
        let Some(size32) = u32::try_from(size).ok().filter(|&s| s <= i32::MAX as u32) else {
            return original(size, reverse, class, align, heap);
        };
        let reverse_end = reverse as u8 != 0;
        if let Some(offset) = small(state, heap_at, size32, reverse_end, delta, lcm) {
            return u64::from(offset).wrapping_add(heap_base);
        }
        match bump(state, size32, reverse_end, delta, lcm) {
            Some(offset) => u64::from(offset).wrapping_add(heap_base),
            None => original(size, reverse, class, align, heap),
        }
    }

    fn lea_target(at: usize, lea: &[u8; 7]) -> usize {
        let displacement = i32::from_le_bytes([lea[3], lea[4], lea[5], lea[6]]);
        (at + lea.len()).wrapping_add_signed(displacement as isize)
    }

    /// # Safety
    /// `base` is the mapped retail 1.0.2.1 image before `spawn_main`.
    pub(super) unsafe fn install(base: usize) {
        if !enabled() {
            tracing::info!("pengvin_opts: g_frameheap per-thread allocator disabled via LARP_FRAMEHEAP_FAST");
            return;
        }
        let holds = |rva: usize, expected: &[u8]| -> bool {
            (unsafe { std::slice::from_raw_parts((base + rva) as *const u8, expected.len()) }) == expected
        };
        if !holds(FRAMEHEAP_AT, &FRAMEHEAP_ENTRY)
            || !FRAMEHEAP_LEAS.iter().all(|(at, lea, _)| holds(*at, lea))
            || FRAMEHEAP_LEAS.iter().any(|&(at, lea, to)| lea_target(base + at, &lea) != base + to)
        {
            tracing::warn!("pengvin_opts: g_frameheap entry/LEA bytes differ, left as is");
            return;
        }
        for (slot, &(_, _, rva)) in TABLES.iter().zip(&FRAMEHEAP_LEAS) {
            slot.store(base + rva, Ordering::Relaxed);
        }
        match unsafe {
            larp_loader::detour(
                base + FRAMEHEAP_AT,
                &FRAMEHEAP_ENTRY,
                &[],
                alloc as *const () as usize,
                &ORIGINAL,
            )
        } {
            Ok(()) => {
                on_flip();
                tracing::info!("pengvin_opts: g_frameheap per-thread 8 KiB slice allocator placed (+0x3_1E30)");
            }
            Err(e) => tracing::warn!(?e, "pengvin_opts: g_frameheap detour failed"),
        }
    }

    #[cfg(test)]
    pub(super) mod tests {
        use super::*;

        #[test]
        fn lcm_and_alignment_match_division_rules() {
            assert_eq!(lcm(16, 32), Some(32));
            assert_eq!(lcm(64, 64), Some(64));
            assert_eq!(lcm(0x30, 16), Some(0x30));
            assert_eq!(lcm(0x30, 64), Some(64 * 3));
            assert_eq!(lcm(12, 18), Some(36));
            assert_eq!(lcm(0, 16), None);
            assert_eq!(lcm(16, 0), None);

            assert_eq!(align_up(10, 0, 16), 16);
            assert_eq!(align_up(16, 0, 16), 16);
            assert_eq!(align_down(31, 0, 16), 16);
            assert_eq!(align_down(32, 0, 16), 32);
        }

        #[test]
        fn piece_take_and_bump_respect_bounds() {
            let mut p = Piece { epoch: 1, start: 0, end: 8192 };
            assert_eq!(p.take(100, false, 0, 16), Some(0));
            assert_eq!(p.start, 100);
            assert_eq!(p.take(200, true, 0, 16), Some((8192 - 200) & !0x7f)); // reverse masks 0x80
            let s = AtomicU64::new(u64::from(4096u32) << 32); // fwd=0, rev=4096
            let a = bump(&s, 100, false, 0, 16).unwrap();
            let b = bump(&s, 100, true, 0, 16).unwrap();
            assert_eq!(a, 0);
            assert!(b >= 100 && b < 4096);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pengvin_patch_bodies_and_hashes_are_exact() {
        assert_eq!(blake3::hash(&STREAM_BIT_ORIGINAL).to_hex().as_str(), STREAM_BIT_BLAKE3);
        assert_eq!(blake3::hash(&BODY).to_hex().as_str(), BODY_BLAKE3);
        assert_eq!(STREAM_BIT_ORIGINAL.len(), STREAM_BIT_TESTED.len());
        assert_eq!(BODY.len(), prefetched().len());
        assert_eq!(MPMC_POP.len(), MPMC_POP_PAUSED.len());
        assert_eq!(BEFORE_SLEEP[..28].len(), IDLE_BEFORE_BOTH_POLLS.len());
        assert_ne!(STREAM_BIT_ORIGINAL, STREAM_BIT_TESTED);
        assert_ne!(BODY, prefetched());
        assert_ne!(MPMC_POP, MPMC_POP_PAUSED);
        assert_ne!(&BEFORE_SLEEP[..28], &IDLE_BEFORE_BOTH_POLLS);
    }
}
