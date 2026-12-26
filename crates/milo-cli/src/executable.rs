//! What `milo build` makes: a copy of `milo`, which has everything that machine code needs, with the
//! compiled program behind it. When it starts and finds one there, it runs that.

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
pub fn name_for(path: &str) -> PathBuf {
    let stem = Path::new(path).file_stem().map_or(OsString::from("main"), OsString::from);
    PathBuf::from(stem).with_extension(env::consts::EXE_EXTENSION)
}

pub fn write(to: &Path, program: &[u8]) -> io::Result<()> {
    if to.is_dir() {
        return Err(io::Error::other("it is a directory; choose another name with `-o`"));
    }
    // An old one may be running, so the new one takes its place at the end.
    let mut new = to.as_os_str().to_owned();
    new.push(".new");
    let result = (|| {
        fs::copy(env::current_exe()?, &new)?;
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
