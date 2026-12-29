//! Stream the bundled helper from the executable on first use. Reading the
//! whole static slice pages the entire Go image into the UI working set.
//! The launcher still checks the final file against its pinned SHA-256.
use super::BRIDGE;
use std::{
    fs::File,
    io::{self, Read, Seek, SeekFrom, Write},
};
use winsafe::HINSTANCE;

fn source() -> Option<File> {
    // Translate the array's RVA to an offset in this on-disk PE. Never
    // dereference a raw pointer or load an executable from a search path.
    let base = HINSTANCE::GetModuleHandle(None).ok()?.ptr() as usize;
    let rva = u32::try_from((BRIDGE.as_ptr() as usize).checked_sub(base)?).ok()?;
    let mut file = File::open(std::env::current_exe().ok()?).ok()?;
    let mut dos = [0; 64];
    file.read_exact(&mut dos).ok()?;
    let header = u32::from_le_bytes(dos[60..].try_into().ok()?);
    file.seek(SeekFrom::Start(header.into())).ok()?;
    let mut coff = [0; 24];
    file.read_exact(&mut coff).ok()?;
    let sections = u16::from_le_bytes([coff[6], coff[7]]);
    if &dos[..2] != b"MZ" || &coff[..4] != b"PE\0\0" || sections > 96 {
        return None;
    }
    let optional = u16::from_le_bytes([coff[20], coff[21]]);
    file.seek(SeekFrom::Current(optional.into())).ok()?;
    for _ in 0..sections {
        let mut section = [0; 40];
        file.read_exact(&mut section).ok()?;
        let start = u32::from_le_bytes(section[12..16].try_into().ok()?);
        let size = u32::from_le_bytes(section[16..20].try_into().ok()?);
        let offset = u32::from_le_bytes(section[20..24].try_into().ok()?);
        if let Some(relative) = rva.checked_sub(start)
            && size
                .checked_sub(relative)
                .is_some_and(|n| n as usize >= BRIDGE.len())
        {
            file.seek(SeekFrom::Start(offset.checked_add(relative)?.into()))
                .ok()?;
            return Some(file);
        }
    }
    None
}

pub(super) fn write(out: &mut File) -> io::Result<()> {
    if let Some(file) = source() {
        let len = BRIDGE.len() as u64;
        let mut input = file.take(len);
        let mut sha = super::Sha256::new();
        use sha2::Digest;
        let mut buf = [0; 32768];
        loop {
            let n = input.read(&mut buf)?;
            if n == 0 {
                break;
            }
            sha.update(&buf[..n]);
            out.write_all(&buf[..n])?;
        }
        if input.limit() == 0 && sha.finalize()[..] == super::BRIDGE_HASH[..] {
            return Ok(());
        }
        // The running application might have been upgraded in place.
        out.rewind()?;
    }
    out.write_all(BRIDGE)
}

#[test]
fn image_range_is_the_exact_helper() -> io::Result<()> {
    let mut file = source().ok_or(io::ErrorKind::NotFound)?;
    let mut buf = [0; 32768];
    for part in BRIDGE.chunks(buf.len()) {
        file.read_exact(&mut buf[..part.len()])?;
        assert!(part == &buf[..part.len()]);
    }
    Ok(())
}

#[test]
fn simultaneous_first_use_never_replaces_the_verified_program() -> io::Result<()> {
    use std::sync::Barrier;
    let dir = std::env::temp_dir().join(format!(
        "fdshell-helper-{:016x}",
        getrandom::u64().map_err(|_| io::ErrorKind::Other)?
    ));
    let start = Barrier::new(8);
    let dir = &dir;
    let results = std::thread::scope(|scope| {
        let threads: Vec<_> = (0..8)
            .map(|_| {
                scope.spawn(|| {
                    start.wait();
                    super::verified_in(dir, "fixture")
                })
            })
            .collect();
        threads
            .into_iter()
            .map(|t| t.join().map_err(|_| io::Error::other("worker"))?)
            .collect::<io::Result<Vec<_>>>()
    })?;
    let file = &results[0].0;
    assert_eq!(std::fs::read_dir(dir)?.count(), 1);
    assert!(results.iter().all(|(p, _)| p == file));
    let other = dir.join("other.tmp");
    std::fs::write(&other, b"unverified")?;
    let file = file.clone();
    drop(results);
    assert!(super::publish_image(&other, &file).is_err());
    std::fs::remove_file(other)?;
    std::fs::write(&file, b"incomplete")?;
    assert!(
        matches!(super::verified_in(dir,"fixture"),Err(e) if e.kind()==io::ErrorKind::InvalidData)
    );
    std::fs::remove_file(file)?;
    std::fs::remove_dir(dir)
}
