//! What `milo build` makes: a copy of the thin `milo-runtime` stub (or `milo` itself if the stub
//! isn't alongside it), with the compiled program behind it. When it starts and finds one there, it
//! runs that.

use std::env;
use std::ffi::OsString;
use std::fs::{self, File};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

/// The end of a file with a program in it. Before it is the program's size, in 8 bytes.
const MARK: &[u8; 16] = b"\nmilo program 1\n";
const END: u64 = 8 + MARK.len() as u64;

/// The program behind this one, if `milo build` put one there.
pub fn program_inside() -> Option<Vec<u8>> {
    let mut file = File::open(env::current_exe().ok()?).ok()?;
    let mut end = [0; END as usize];
    file.seek(SeekFrom::End(-(END as i64))).ok()?;
    file.read_exact(&mut end).ok()?;
    let (size, mark) = end.split_at(8);
    if mark != MARK {
        return None;
    }
    let size = u64::from_le_bytes(size.try_into().expect("8 bytes"));
    file.seek(SeekFrom::End(-((END + size) as i64))).ok()?;
    let mut program = Vec::with_capacity(size as usize);
    file.take(size).read_to_end(&mut program).ok()?;
    Some(program)
}

/// Where the program of a file goes: `app/main.milo` makes `main`, here.
#[allow(dead_code)]
pub fn name_for(path: &str) -> PathBuf {
    let stem = Path::new(path).file_stem().map_or(OsString::from("main"), OsString::from);
    PathBuf::from(stem).with_extension(env::consts::EXE_EXTENSION)
}

/// Prefers a matching `milo-runtime` next to `milo`, falling back to `milo` itself.
#[allow(dead_code)]
fn stub_path() -> io::Result<PathBuf> {
    let exe = env::current_exe()?;
    if let Some(dir) = exe.parent() {
        let stub = dir.join("milo-runtime").with_extension(env::consts::EXE_EXTENSION);
        if let Ok(bytes) = fs::read(&stub) {
            if contains_bytes(&bytes, &milo_native::ABI_MARK) {
                return Ok(stub);
            }
        }
    }
    Ok(exe)
}

#[allow(dead_code)]
fn contains_bytes(haystack: &[u8], needle: &[u8]) -> bool {
    let Some((&first, rest)) = needle.split_first() else { return true };
    let Some(last) = haystack.len().checked_sub(needle.len()) else { return false };
    let mut i = 0;
    while i <= last {
        if haystack[i] == first && &haystack[i + 1..i + 1 + rest.len()] == rest {
            return true;
        }
        i += 1;
    }
    false
}

#[allow(dead_code)]
pub fn write(to: &Path, program: &[u8]) -> io::Result<()> {
    if to.is_dir() {
        return Err(io::Error::other("it is a directory; choose another name with `-o`"));
    }
    // An old one may be running, so the new one takes its place at the end.
    let mut new = to.as_os_str().to_owned();
    new.push(".new");
    let result = (|| {
        fs::copy(stub_path()?, &new)?;
        let mut file = File::options().append(true).open(&new)?;
        file.write_all(program)?;
        file.write_all(&(program.len() as u64).to_le_bytes())?;
        file.write_all(MARK)?;
        fs::rename(&new, to)
    })();
    if result.is_err() {
        // It may not even be there.
        let _ = fs::remove_file(&new);
    }
    result
}
