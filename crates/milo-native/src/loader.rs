//! Loads compiled machine code into executable memory and patches its holes.
//!
//! This replaces `cranelift-jit` for loading so that `Native::load` (and the thin runtime stub
//! embedded by `milo build`) needs no Cranelift at all.

use crate::image::{Address, Code, Reloc, Target};
use std::collections::HashMap;
use std::ptr;

/// Each trampoline takes 16 bytes, aligned to 16, so a PC-relative call can always reach it.
const TRAMPOLINE_SIZE: usize = 16;

/// Helper targets are the same in every chunk, so they share one trampoline. Anything else is
/// keyed by the chunk that uses it.
fn trampoline_key(of: Address, chunk: usize) -> (Address, usize) {
    (of, if matches!(of, Address::Helper(_)) { 0 } else { chunk })
}

/// Writes a small jump to `target` into `slot`, which has `TRAMPOLINE_SIZE` bytes. It clobbers
/// no registers on x86-64 and only the scratch register x16 on aarch64.
fn write_trampoline(slot: *mut u8, target: usize) {
    let mut bytes = [0xccu8; TRAMPOLINE_SIZE];
    #[cfg(target_arch = "x86_64")]
    {
        // `jmp qword ptr [rip + 0]`, followed by the 8-byte address.
        bytes[..6].copy_from_slice(&[0xff, 0x25, 0, 0, 0, 0]);
        bytes[6..14].copy_from_slice(&(target as u64).to_le_bytes());
    }
    #[cfg(target_arch = "aarch64")]
    {
        // `ldr x16, #8` then `br x16`, followed by the 8-byte address.
        bytes[..4].copy_from_slice(&0x5800_0050u32.to_le_bytes());
        bytes[4..8].copy_from_slice(&0xd61f_0200u32.to_le_bytes());
        bytes[8..16].copy_from_slice(&(target as u64).to_le_bytes());
    }
    #[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
    {
        let _ = target;
        unimplemented!("helper trampolines are only implemented for x86-64 and aarch64");
    }
    // SAFETY: `slot` starts a 16-byte trampoline slot in the RW mapping.
    unsafe {
        ptr::copy_nonoverlapping(bytes.as_ptr(), slot, TRAMPOLINE_SIZE);
    }
}

/// Executable memory holding the machine code of a `Native` program.
pub struct CodeMemory {
    ptr: *mut u8,
    len: usize,
}

impl CodeMemory {
    /// Allocates memory for `code`, copies each function, patches every hole, and makes the memory
    /// executable. Returns the allocation and the entry address for each slot in `code`.
    pub fn load(
        code: &[Option<Code>],
        wrapper_base: usize,
        mut address: impl FnMut(Address, usize) -> usize,
    ) -> (Self, Vec<*const u8>) {
        let mut offsets: Vec<Option<usize>> = Vec::with_capacity(code.len());
        let mut total: usize = 0;
        for c in code {
            match c {
                Some(c) => {
                    let align = (c.alignment as usize).max(1);
                    debug_assert!(align.is_power_of_two());
                    total = (total + align - 1) & !(align - 1);
                    offsets.push(Some(total));
                    total += c.bytes.len();
                }
                None => offsets.push(None),
            }
        }
        // Every PC-relative address target is reached through a trampoline in this same mapping,
        // so it is always within reach of the call.
        let mut keys: Vec<(Address, usize)> = Vec::new();
        let mut trampoline_index: HashMap<(Address, usize), usize> = HashMap::new();
        for (i, c) in code.iter().enumerate() {
            let Some(c) = c else { continue };
            for hole in &c.holes {
                let Target::Address(a) = hole.of else { continue };
                if hole.kind == Reloc::Abs8 {
                    continue;
                }
                let key = trampoline_key(a, i);
                if !trampoline_index.contains_key(&key) {
                    trampoline_index.insert(key, keys.len());
                    keys.push(key);
                }
            }
        }
        total = (total + 15) & !15;
        let mut trampoline_offsets = Vec::with_capacity(keys.len());
        for _ in &keys {
            trampoline_offsets.push(total);
            total += TRAMPOLINE_SIZE;
        }
        if total == 0 {
            return (Self { ptr: ptr::null_mut(), len: 0 }, vec![ptr::null(); code.len()]);
        }
        let page = page_size();
        let len = (total + page - 1) & !(page - 1);
        let base = alloc_rw(len);
        let mut addrs: Vec<*const u8> = vec![ptr::null(); code.len()];
        for (i, off) in offsets.iter().enumerate() {
            if let Some(off) = *off {
                // SAFETY: `off + bytes.len() <= total <= len`, all within the `mmap` region.
                addrs[i] = unsafe { base.add(off) };
            }
        }
        for (idx, &(of, chunk)) in keys.iter().enumerate() {
            let target = address(of, chunk);
            // SAFETY: `trampoline_offsets[idx] + TRAMPOLINE_SIZE <= total <= len`.
            let slot = unsafe { base.add(trampoline_offsets[idx]) };
            write_trampoline(slot, target);
        }
        for (i, c) in code.iter().enumerate() {
            let Some(c) = c else { continue };
            let fn_ptr = addrs[i].cast_mut();
            // SAFETY: `fn_ptr` has room for `c.bytes.len()` bytes and does not overlap `c.bytes`.
            unsafe {
                ptr::copy_nonoverlapping(c.bytes.as_ptr(), fn_ptr, c.bytes.len());
            }
            for hole in &c.holes {
                let at = hole.offset as usize;
                // SAFETY: Cranelift places every relocation within `c.bytes`.
                let patch_ptr = unsafe { fn_ptr.add(at) };
                let patch_addr = patch_ptr as usize;
                match hole.of {
                    Target::Address(a) if hole.kind == Reloc::Abs8 => {
                        let to = (address(a, i) as i64).wrapping_add(hole.addend);
                        // SAFETY: 8 bytes inside `c.bytes`.
                        unsafe {
                            ptr::copy_nonoverlapping(to.to_ne_bytes().as_ptr(), patch_ptr, 8);
                        }
                    }
                    Target::Address(a) => {
                        let idx = trampoline_index[&trampoline_key(a, i)];
                        // SAFETY: `trampoline_offsets[idx] < total <= len`.
                        let trampoline_addr = unsafe { base.add(trampoline_offsets[idx]) } as usize;
                        patch_reloc(patch_ptr, patch_addr, trampoline_addr, hole.addend, hole.kind);
                    }
                    Target::Function(f) => {
                        let target = addrs[f as usize];
                        assert!(!target.is_null(), "what is called is used");
                        let target_addr = target as usize;
                        patch_reloc(patch_ptr, patch_addr, target_addr, hole.addend, hole.kind);
                    }
                    Target::Wrapper(w) => {
                        let target = addrs[wrapper_base + w as usize];
                        assert!(!target.is_null(), "the wrapper is there");
                        patch_reloc(patch_ptr, patch_addr, target as usize, hole.addend, hole.kind);
                    }
                }
            }
        }
        make_rx(base, len);
        (Self { ptr: base, len }, addrs)
    }
}

impl Drop for CodeMemory {
    fn drop(&mut self) {
        if self.len > 0 && !self.ptr.is_null() {
            free_mem(self.ptr, self.len);
        }
    }
}

fn patch_reloc(patch_ptr: *mut u8, patch_addr: usize, target_addr: usize, addend: i64, kind: Reloc) {
    match kind {
        Reloc::Abs8 => {
            let to = (target_addr as i64).wrapping_add(addend);
            // SAFETY: 8 bytes inside the function's code buffer.
            unsafe {
                ptr::copy_nonoverlapping(to.to_ne_bytes().as_ptr(), patch_ptr, 8);
            }
        }
        Reloc::X86PCRel4 | Reloc::X86CallPCRel4 => {
            let delta = (target_addr as i128 + i128::from(addend)) - (patch_addr as i128);
            let delta = i32::try_from(delta).expect("call target within 2 GiB");
            // SAFETY: 4 bytes inside the function's code buffer.
            unsafe {
                ptr::copy_nonoverlapping(delta.to_le_bytes().as_ptr(), patch_ptr, 4);
            }
        }
        Reloc::Arm64Call => {
            let delta = (target_addr as i128 + i128::from(addend)) - (patch_addr as i128);
            assert!(delta & 3 == 0 && (-(1 << 27)..(1 << 27)).contains(&delta), "arm64 call target out of range");
            // SAFETY: 4-byte aligned instruction inside the function's code buffer.
            unsafe {
                let mut bytes = [0u8; 4];
                ptr::copy_nonoverlapping(patch_ptr, bytes.as_mut_ptr(), 4);
                let insn = u32::from_le_bytes(bytes);
                let patched = (insn & !0x03ff_ffff) | (((delta >> 2) as u32) & 0x03ff_ffff);
                ptr::copy_nonoverlapping(patched.to_le_bytes().as_ptr(), patch_ptr, 4);
            }
        }
    }
}

#[cfg(unix)]
fn page_size() -> usize {
    // SAFETY: `sysconf(_SC_PAGESIZE)` has no preconditions.
    let n = unsafe { libc::sysconf(libc::_SC_PAGESIZE) };
    if n > 0 { n as usize } else { 4096 }
}

#[cfg(unix)]
fn alloc_rw(len: usize) -> *mut u8 {
    // SAFETY: anonymous private RW mapping of `len` bytes.
    let ptr = unsafe {
        libc::mmap(
            ptr::null_mut(),
            len,
            libc::PROT_READ | libc::PROT_WRITE,
            libc::MAP_PRIVATE | libc::MAP_ANONYMOUS,
            -1,
            0,
        )
    };
    assert!(ptr != libc::MAP_FAILED, "mmap failed for {len} bytes of machine code");
    ptr.cast::<u8>()
}

#[cfg(unix)]
fn make_rx(ptr: *mut u8, len: usize) {
    #[cfg(target_arch = "aarch64")]
    {
        unsafe extern "C" {
            fn __clear_cache(start: *mut u8, end: *mut u8);
        }
        // SAFETY: `ptr..ptr+len` is the freshly written code region.
        unsafe { __clear_cache(ptr, ptr.add(len)) };
    }
    // SAFETY: `ptr` and `len` come from `alloc_rw`.
    let rc = unsafe { libc::mprotect(ptr.cast(), len, libc::PROT_READ | libc::PROT_EXEC) };
    assert!(rc == 0, "mprotect failed for {len} bytes of machine code");
}

#[cfg(unix)]
fn free_mem(ptr: *mut u8, len: usize) {
    // SAFETY: `ptr` and `len` come from `alloc_rw` and no code is executing in it.
    unsafe {
        libc::munmap(ptr.cast(), len);
    }
}
