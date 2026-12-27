//! Loads compiled machine code into executable memory and patches its holes.
//!
//! This replaces `cranelift-jit` for loading so that `Native::load` (and the thin runtime stub
//! embedded by `milo build`) needs no Cranelift at all.

use crate::image::{Address, Code, Reloc, Target};
use std::ptr;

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
                    Target::Address(a) => {
                        assert_eq!(hole.kind, Reloc::Abs8, "{hole:?}");
                        let to = (address(a, i) as i64).wrapping_add(hole.addend);
                        // SAFETY: 8 bytes inside `c.bytes`.
                        unsafe {
                            ptr::copy_nonoverlapping(to.to_ne_bytes().as_ptr(), patch_ptr, 8);
                        }
                    }
                    Target::Function(f) => {
                        let target = addrs[f as usize];
                        assert!(!target.is_null(), "what is called is used");
                        let target_addr = target as usize;
                        patch_reloc(patch_ptr, patch_addr, target_addr, hole.addend, hole.kind);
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
