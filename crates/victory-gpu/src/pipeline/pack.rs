//! Every pipeline `victory warm` (the launcher's Prepare) makes, kept in a
//! pack of our own as the driver's compiled blob (`GetCachedBlob`), and
//! made from it in a run (`CachedPSO`) instead of compiled again.
//!
//! Prepare made all ~84k known pipelines for the driver's own cache on disk,
//! and the runs counted on finding them there. The NVIDIA driver keeps about
//! 2 GB of it whatever its panel says (2.01 GB after a full Prepare, twice,
//! 2026-11-29, the second time with the cache size raised): the rest was
//! gone again, and a first visit compiled them in the game (57 pipelines in
//! one new area, waits of up to 3.7 s in a frame). AMD's panel has no size
//! at all. A cached blob is the D3D12 way for an application to keep what
//! the driver compiled, on any card: the driver refuses a blob of another
//! adapter or driver (`D3D12_ERROR_DRIVER_VERSION_MISMATCH`,
//! `D3D12_ERROR_ADAPTER_NOT_FOUND`), and the pipeline is then compiled as
//! before.
//!
//! Each `warm` process appends to a part of its own ([`record_to`],
//! [`keep`]); the parent joins the parts into the pack ([`merge`]): records
//! of [`MAGIC`], the pipeline's library name (32 ASCII bytes), the blob's
//! length and the blob; beside it an index (name, offset, length) and the
//! fingerprint the blobs were made under ([`ID`]: translations and driver),
//! so that a driver update drops the pack instead of having every blob
//! refused. Pipelines with static samplers are kept under the name that
//! holds their samplers' places (`places`), and only once the parent found
//! a `warm` process's places to be the runs' own (`places::check_prepared`);
//! else they are not kept, as they skip the library
//! (`library::with_static_samplers`). A `warm` process makes a pipeline the
//! pack has already from its blob ([`make`]), so that Prepare going over
//! every pipeline again compiles only those it lacks.
//!
//! A run maps the pack (only the blobs it makes pipelines from are read)
//! and lets each blob's pages go from its memory once the pipeline is made:
//! the driver copies what it needs during the call.

use std::collections::{HashMap, HashSet};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Mutex, OnceLock};

use windows::Win32::Graphics::Direct3D12::ID3D12PipelineState;

const PACK: &str = "pipeline-pack.bin";
const INDEX: &str = "pipeline-pack.idx";
const ID: &str = "pipeline-pack.id";
const PARTS: &str = "pack-parts";
const MAGIC: u32 = u32::from_le_bytes(*b"PPK1");
/// Names are 32 hex characters (`library::name`).
const NAME: usize = 32;
const HEAD: usize = 4 + NAME + 4;
const ENTRY: usize = NAME + 8 + 4;
/// No blob is this large; a length that says so is damage.
const BLOB_MAX: usize = 64 << 20;

/// The part this process appends to (`victory warm --these`).
static WRITER: Mutex<Option<std::fs::File>> = Mutex::new(None);
/// The folder of the pack a `warm` process appends to ([`record_to`]): it
/// also makes pipelines from the pack there ([`make`]), which a run's
/// library folder names otherwise.
static RECORD_DIR: OnceLock<PathBuf> = OnceLock::new();

/// This process keeps the blob of every pipeline it makes in a part of its
/// own under `dir` (a `warm` child).
pub fn record_to(dir: &Path) {
    let _ = RECORD_DIR.set(dir.to_owned());
    let parts = dir.join(PARTS);
    if std::fs::create_dir_all(&parts).is_err() {
        return;
    }
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
    let path = parts.join(format!("part-{}-{nanos}.bin", std::process::id()));
    if let Ok(file) = std::fs::File::create(path) {
        *WRITER.lock().unwrap_or_else(|e| e.into_inner()) = Some(file);
    }
}

/// One record: magic, name, length, blob.
fn record(name: &[u8; NAME], blob: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(HEAD + blob.len());
    out.extend_from_slice(&MAGIC.to_le_bytes());
    out.extend_from_slice(name);
    out.extend_from_slice(&(blob.len() as u32).to_le_bytes());
    out.extend_from_slice(blob);
    out
}

fn name_bytes(name: &str) -> Option<[u8; NAME]> {
    name.as_bytes().try_into().ok()
}

/// The pipeline `name` was just made: its blob goes into this process's
/// part, if it keeps one ([`record_to`]).
pub(super) fn keep(name: &str, pso: &ID3D12PipelineState) {
    let mut writer = WRITER.lock().unwrap_or_else(|e| e.into_inner());
    let Some(file) = writer.as_mut() else { return };
    let Some(name) = name_bytes(name) else { return };
    // SAFETY: a live pipeline; the blob is read while held.
    let Ok(blob) = (unsafe { pso.GetCachedBlob() }) else { return };
    // SAFETY: the blob's own pointer and size.
    let bytes = unsafe { std::slice::from_raw_parts(blob.GetBufferPointer().cast::<u8>(), blob.GetBufferSize()) };
    if bytes.is_empty() || bytes.len() > BLOB_MAX {
        return;
    }
    // One write per record: a process that dies leaves whole records and
    // at most a cut last one, which `merge` leaves out.
    let _ = file.write_all(&record(&name, bytes)).and_then(|()| file.flush());
}

/// The whole records in `bytes`: (name, offset of the blob, length).
fn records(bytes: &[u8]) -> Vec<([u8; NAME], usize, usize)> {
    let mut out = Vec::new();
    let mut at = 0;
    while at + HEAD <= bytes.len() {
        let magic = u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap_or_default());
        let name: [u8; NAME] = bytes[at + 4..at + 4 + NAME].try_into().unwrap_or([0; NAME]);
        let len = u32::from_le_bytes(bytes[at + 4 + NAME..at + HEAD].try_into().unwrap_or_default()) as usize;
        if magic != MAGIC || len == 0 || len > BLOB_MAX || at + HEAD + len > bytes.len() {
            break;
        }
        out.push((name, at + HEAD, len));
        at += HEAD + len;
    }
    out
}

fn read_index(dir: &Path) -> Vec<([u8; NAME], u64, u32)> {
    let bytes = std::fs::read(dir.join(INDEX)).unwrap_or_default();
    bytes
        .chunks_exact(ENTRY)
        .map(|e| {
            (
                e[..NAME].try_into().unwrap_or([0; NAME]),
                u64::from_le_bytes(e[NAME..NAME + 8].try_into().unwrap_or_default()),
                u32::from_le_bytes(e[NAME + 8..].try_into().unwrap_or_default()),
            )
        })
        .collect()
}

/// What [`merge`] did: records joined, and the pack's size and records after.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Merged {
    pub added: usize,
    pub bytes: u64,
    pub pipelines: usize,
}

/// Joins the parts under `dir` into the pack, made under `fingerprint`: a
/// pack of another fingerprint (another driver or translations) is dropped
/// first. A name the pack has already is left out. The parts are deleted.
pub fn merge(dir: &Path, fingerprint: &str) -> std::io::Result<Merged> {
    let id = std::fs::read_to_string(dir.join(ID)).unwrap_or_default();
    if id.trim() != fingerprint {
        let _ = std::fs::remove_file(dir.join(PACK));
        let _ = std::fs::remove_file(dir.join(INDEX));
    }
    let mut known: HashSet<[u8; NAME]> = read_index(dir).into_iter().map(|e| e.0).collect();
    let parts: Vec<PathBuf> = std::fs::read_dir(dir.join(PARTS))
        .map(|d| d.flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|x| x == "bin")).collect())
        .unwrap_or_default();
    let mut added = 0;
    if !parts.is_empty() {
        let mut pack = std::fs::OpenOptions::new().create(true).append(true).open(dir.join(PACK))?;
        let mut index = std::fs::OpenOptions::new().create(true).append(true).open(dir.join(INDEX))?;
        let mut offset = pack.metadata()?.len();
        std::fs::write(dir.join(ID), fingerprint)?;
        for part in parts {
            let mut bytes = Vec::new();
            if std::fs::File::open(&part).and_then(|mut f| f.read_to_end(&mut bytes)).is_err() {
                // A writer still has it (a warm running beside): next time.
                continue;
            }
            let mut out = Vec::new();
            let mut entries = Vec::new();
            for (name, at, len) in records(&bytes) {
                if !known.insert(name) {
                    continue;
                }
                let blob = offset + out.len() as u64 + HEAD as u64;
                out.extend_from_slice(&record(&name, &bytes[at..at + len]));
                entries.extend_from_slice(&name);
                entries.extend_from_slice(&blob.to_le_bytes());
                entries.extend_from_slice(&(len as u32).to_le_bytes());
                added += 1;
            }
            // The blobs first: an index entry never points past the pack.
            pack.write_all(&out)?;
            pack.flush()?;
            index.write_all(&entries)?;
            index.flush()?;
            offset += out.len() as u64;
            let _ = std::fs::remove_file(&part);
        }
    }
    let bytes = std::fs::metadata(dir.join(PACK)).map_or(0, |m| m.len());
    Ok(Merged { added, bytes, pipelines: known.len() })
}

/// The pack a run makes pipelines from.
struct Pack {
    file: super::library::Mapped,
    index: HashMap<[u8; NAME], (usize, usize)>,
}

// SAFETY: a read-only view that lives as long as the process; the index is
// never changed after it is made.
unsafe impl Send for Pack {}
// SAFETY: as above.
unsafe impl Sync for Pack {}

/// Made from the pack, refused by the driver (each then compiled), since
/// the start; and whether the pack is given up on.
pub(crate) static FROM_PACK: AtomicU64 = AtomicU64::new(0);
pub(crate) static REFUSED: AtomicU64 = AtomicU64::new(0);
static GIVEN_UP: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
/// Refusals with none accepted after which the pack is not asked again (a
/// driver the fingerprint did not tell apart).
const REFUSED_MAX: u64 = 32;

fn pack() -> Option<&'static Pack> {
    static PACK_ONCE: OnceLock<Option<Pack>> = OnceLock::new();
    PACK_ONCE
        .get_or_init(|| {
            let dir = super::library::folder().or_else(|| RECORD_DIR.get().cloned())?;
            let id = std::fs::read_to_string(dir.join(ID)).ok()?;
            let now = super::known::fingerprint();
            if id.trim() != now {
                tracing::info!(made_under = id.trim(), now, "pipeline pack of other translations or another driver: not used");
                return None;
            }
            let file = super::library::Mapped::open_holding(&dir.join(PACK), true)?;
            let len = file.bytes().len();
            let index: HashMap<[u8; NAME], (usize, usize)> = read_index(&dir)
                .into_iter()
                .filter(|&(_, at, n)| (at as usize).checked_add(n as usize).is_some_and(|end| end <= len))
                .map(|(name, at, n)| (name, (at as usize, n as usize)))
                .collect();
            tracing::info!(pipelines = index.len(), bytes = len, "pipeline pack mapped (pipelines Prepare made, VICTORY_PIPELINE_PACK)");
            Some(Pack { file, index })
        })
        .as_ref()
}

/// Whether runs make pipelines from the pack (`VICTORY_PIPELINE_PACK`, on
/// unless 0).
fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_PIPELINE_PACK").is_none_or(|v| v != "0"))
}

/// The pipeline `name` made from its blob in the pack by `create` (which
/// puts the blob in its description), if the pack has it and the driver
/// takes it.
pub(super) fn make<T>(
    name: &str,
    create: &impl Fn(Option<&[u8]>) -> windows::core::Result<T>,
) -> Option<T> {
    if !on() || GIVEN_UP.load(Relaxed) {
        return None;
    }
    let pack = pack()?;
    let &(at, len) = pack.index.get(&name_bytes(name)?)?;
    let blob = &pack.file.bytes()[at..at + len];
    let made = create(Some(blob));
    // The driver took what it needs during the call: the blob's pages may
    // leave this process's memory (unlocking pages that are not locked
    // fails, as expected, and takes them out of the working set).
    // SAFETY: inside the pack's view.
    unsafe { windows_sys::Win32::System::Memory::VirtualUnlock(blob.as_ptr().cast(), len) };
    match made {
        Ok(pso) => {
            FROM_PACK.fetch_add(1, Relaxed);
            Some(pso)
        }
        Err(e) => {
            let refused = REFUSED.fetch_add(1, Relaxed) + 1;
            if refused == 1 {
                tracing::info!(error = %e, "a pipeline's blob in the pack was refused by the driver: compiled instead");
            }
            if refused >= REFUSED_MAX && FROM_PACK.load(Relaxed) == 0 {
                GIVEN_UP.store(true, Relaxed);
                tracing::warn!(refused, "the pipeline pack is refused by this driver: not used for the rest of the run");
            }
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn name(n: u8) -> [u8; NAME] {
        [b'a' + n; NAME]
    }

    /// On this PC's card: a pipeline made from its own blob, through a
    /// description and through a stream with the blob's subobject added
    /// (`host::stream_with_blob`); a blob that is not one is refused, so the
    /// run compiles instead.
    #[test]
    fn the_driver_makes_a_pipeline_from_its_blob() {
        use windows::Win32::Graphics::Direct3D::Fxc::D3DCompile;
        use windows::Win32::Graphics::Direct3D::ID3DBlob;
        use windows::Win32::Graphics::Direct3D12::*;
        use windows::core::{Interface, s};
        let Some(host) = crate::host::host() else { return };
        let source = br#"#define RS "UAV(u0)"
RWByteAddressBuffer o : register(u0);
[RootSignature(RS)][numthreads(64, 1, 1)] void main(uint i : SV_DispatchThreadID) { o.Store(i * 4, i * 3 + 1); }"#;
        let mut code: Option<ID3DBlob> = None;
        // SAFETY: the source and names outlive the call.
        unsafe { D3DCompile(source.as_ptr().cast(), source.len(), s!("pack"), None, None, s!("main"), s!("cs_5_1"), 0, 0, &mut code, None) }
            .unwrap();
        let code = code.unwrap();
        // SAFETY: the blob's own pointer and size, alive below.
        let cs = unsafe { D3D12_SHADER_BYTECODE { pShaderBytecode: code.GetBufferPointer(), BytecodeLength: code.GetBufferSize() } };
        let desc = D3D12_COMPUTE_PIPELINE_STATE_DESC { CS: cs, ..Default::default() };
        // SAFETY: a description of live data (the root signature is the shader's).
        let first: ID3D12PipelineState = unsafe { host.device.CreateComputePipelineState(&desc) }.unwrap();
        // SAFETY: a live pipeline.
        let blob = unsafe { first.GetCachedBlob() }.unwrap();
        // SAFETY: the blob's own pointer and size.
        let bytes = unsafe { std::slice::from_raw_parts(blob.GetBufferPointer().cast::<u8>(), blob.GetBufferSize()) }.to_vec();
        assert!(!bytes.is_empty());
        let with = |b: &[u8]| {
            let mut d = desc.clone();
            d.CachedPSO = D3D12_CACHED_PIPELINE_STATE { pCachedBlob: b.as_ptr().cast(), CachedBlobSizeInBytes: b.len() };
            // SAFETY: as above, the blob alive for the call.
            unsafe { host.device.CreateComputePipelineState::<ID3D12PipelineState>(&d) }
        };
        assert!(with(&bytes).is_ok(), "the driver refused its own blob");
        assert!(with(&vec![0x5a; bytes.len()]).is_err(), "a blob of noise was taken");
        // Through a stream.
        let mut stream = super::super::host::Sub(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_CS, cs);
        let mut words = super::super::host::stream_with_blob(&stream, &bytes);
        let device = host.device.cast::<ID3D12Device2>().unwrap();
        let streamed = |p: *mut std::ffi::c_void, n: usize| {
            let d = D3D12_PIPELINE_STATE_STREAM_DESC { SizeInBytes: n, pPipelineStateSubobjectStream: p };
            // SAFETY: whole subobjects pointing at live data.
            unsafe { device.CreatePipelineState::<ID3D12PipelineState>(&d) }
        };
        let made = streamed(std::ptr::from_mut(&mut stream).cast(), size_of_val(&stream)).unwrap();
        let from_desc = streamed(words.as_mut_ptr().cast(), words.len() * 8);
        // The blob of the pipeline the stream made (as `warm` keeps it).
        // SAFETY: a live pipeline.
        let own = unsafe { made.GetCachedBlob() }.unwrap();
        // SAFETY: the blob's own pointer and size.
        let own = unsafe { std::slice::from_raw_parts(own.GetBufferPointer().cast::<u8>(), own.GetBufferSize()) }.to_vec();
        words = super::super::host::stream_with_blob(&stream, &own);
        let from_stream = streamed(words.as_mut_ptr().cast(), words.len() * 8);
        assert!(from_stream.is_ok(), "the stream with its own blob was refused: {:?} (desc's blob: {:?})", from_stream.err(), from_desc.err());
    }

    #[test]
    fn parts_are_joined_once_and_a_cut_record_is_left_out() {
        let dir = std::env::temp_dir().join(format!("victory-pack-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join(PARTS)).unwrap();
        let mut one = record(&name(0), b"first blob");
        one.extend(record(&name(1), &[7; 300]));
        std::fs::write(dir.join(PARTS).join("part-1.bin"), &one).unwrap();
        // A second process made pipeline 1 too, then died inside a record.
        let mut two = record(&name(1), &[9; 300]);
        two.extend(record(&name(2), b"third"));
        let cut = record(&name(3), &[1; 50]);
        two.extend(&cut[..cut.len() - 10]);
        std::fs::write(dir.join(PARTS).join("part-2.bin"), &two).unwrap();
        let merged = merge(&dir, "fp").unwrap();
        assert_eq!((merged.added, merged.pipelines), (3, 3));
        assert!(std::fs::read_dir(dir.join(PARTS)).unwrap().next().is_none());
        let pack = std::fs::read(dir.join(PACK)).unwrap();
        let index = read_index(&dir);
        assert_eq!(index.len(), 3);
        let blob = |n: u8| {
            let &(_, at, len) = index.iter().find(|e| e.0 == name(n)).unwrap();
            pack[at as usize..at as usize + len as usize].to_vec()
        };
        assert_eq!(blob(0), b"first blob");
        assert_eq!(blob(1), vec![7; 300]);
        assert_eq!(blob(2), b"third");
        assert_eq!(records(&pack).len(), 3);
        // Nothing new: nothing changes.
        assert_eq!(merge(&dir, "fp").unwrap(), Merged { added: 0, bytes: pack.len() as u64, pipelines: 3 });
        // Another driver: the pack starts again.
        std::fs::write(dir.join(PARTS).join("part-3.bin"), record(&name(4), b"new")).unwrap();
        let again = merge(&dir, "other").unwrap();
        assert_eq!((again.added, again.pipelines), (1, 1));
        assert_eq!(std::fs::read_to_string(dir.join(ID)).unwrap(), "other");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
