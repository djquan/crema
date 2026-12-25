//! The recognition models: which there are, whether they are here, and fetching them. This is
//! the only code in Crema that uses the network, and it runs only when the user asks.

use std::fs;
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use crema_io::FileStamp;
use crema_vision::{FaceModel, PeopleModels, PetModels};
use serde::{Deserialize, Serialize};
use ureq::tls::{TlsConfig, TlsProvider};

use crate::{UnknownSettings, private_dir};

/// A model as published. Its length and hash are fixed, so whatever serves it can hand over
/// these bytes or nothing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ModelFile {
    pub name: &'static str,
    pub url: &'static str,
    pub bytes: u64,
    pub blake3: &'static str,
    /// Who made it and under what license, for the settings.
    pub credit: &'static str,
}

impl ModelFile {
    fn check_name(&self) -> Result<(), ModelError> {
        if Path::new(self.name).file_name() != Some(self.name.as_ref()) {
            return Err(ModelError::Io {
                path: self.name.into(),
                source: io::Error::new(io::ErrorKind::InvalidInput, "invalid model file name"),
            });
        }
        Ok(())
    }
}

const FACE_DETECTOR: ModelFile = ModelFile {
    name: "yunet-2023mar.onnx",
    url: "https://huggingface.co/opencv/face_detection_yunet/resolve/3cc26e7f1014a5ee5d74a42acee58bafc9d0a310/face_detection_yunet_2023mar.onnx",
    bytes: 232_589,
    blake3: "3d5938c4cd5a02dc416f1cd1f7fc1f662a22adc370477112c871954587e63431",
    credit: "YuNet, MIT",
};
const SFACE: ModelFile = ModelFile {
    name: "sface-2021dec.onnx",
    url: "https://huggingface.co/opencv/face_recognition_sface/resolve/3d7082438a6e4551e840c9b2bb60b71e8da4b524/face_recognition_sface_2021dec.onnx",
    bytes: 38_696_353,
    blake3: "584d0f5792e9e776ab5e5bf3f559f2310ff8fdd3b39f94dd364751046592b512",
    credit: "SFace, Apache 2.0",
};
const AURAFACE: ModelFile = ModelFile {
    name: "auraface-v1.onnx",
    url: "https://huggingface.co/fal/AuraFace-v1/resolve/af6d057c9b0ec4071d4c49c80e3539258798b609/glintr100.onnx",
    bytes: 260_694_151,
    blake3: "6e0e149eed58099079694358a72f9ae56b1e7dc864198c3ab34fe2fda50cfcb7",
    credit: "AuraFace, Apache 2.0",
};
const ANIMAL_DETECTOR: ModelFile = ModelFile {
    name: "dfine-nano-coco.onnx",
    url: "https://huggingface.co/inference4j/dfine-nano-coco/resolve/124d0031d4cee7fe54aacdbf933fca5214522023/model.onnx",
    bytes: 15_436_953,
    blake3: "87e11789a00c7a9611b1b2496fbbd9f8bf049b9a89e43bd4f36c6754a87040c5",
    credit: "D-FINE, Apache 2.0",
};
const PETS: ModelFile = ModelFile {
    name: "dinov2-small-pets.safetensors",
    url: "https://huggingface.co/AvitoTech/DINO-v2-small-for-animal-identification/resolve/a3ea88f20537d9c605da65894243ab68469db1bd/model.safetensors",
    bytes: 88_249_960,
    blake3: "5f6685c54df4b23ebfd93d59a7b6a305d1375cc94bc021572dbe1bdd882bd180",
    credit: "DINOv2 for pets by AvitoTech, Apache 2.0",
};

/// Cuts out what a picture is of, for a mask.
pub const SUBJECT: ModelFile = ModelFile {
    name: "birefnet-lite-fp16.onnx",
    url: "https://huggingface.co/onnx-community/BiRefNet_lite-ONNX/resolve/de15b22ba131738a16dff04aab8bdf8dc32e3ac1/onnx/model_fp16.onnx",
    bytes: 114_538_221,
    blake3: "55deb0256656b8c16e80cfc3bbc0f480922dae1278b390e4525f947047c7b70d",
    credit: "BiRefNet lite, MIT",
};

/// The choice of model for people.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PeopleModel {
    Small,
    Large,
}

impl PeopleModel {
    pub const ALL: [PeopleModel; 2] = [PeopleModel::Small, PeopleModel::Large];

    pub fn files(self) -> [ModelFile; 2] {
        match self {
            PeopleModel::Small => [FACE_DETECTOR, SFACE],
            PeopleModel::Large => [FACE_DETECTOR, AURAFACE],
        }
    }

    fn kind(self) -> FaceModel {
        match self {
            PeopleModel::Small => FaceModel::SFace,
            PeopleModel::Large => FaceModel::AuraFace,
        }
    }
}

pub const PET_FILES: [ModelFile; 2] = [ANIMAL_DETECTOR, PETS];
const EVERY_FILE: [ModelFile; 6] = [
    FACE_DETECTOR,
    SFACE,
    AURAFACE,
    ANIMAL_DETECTOR,
    PETS,
    SUBJECT,
];

/// What the user turned on. Everything is off until they do.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Recognition {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub people: Option<PeopleModel>,
    pub pets: bool,
    #[serde(flatten)]
    pub unknown: UnknownSettings,
}

impl Recognition {
    pub fn any(&self) -> bool {
        self.people.is_some() || self.pets
    }

    pub fn files(&self) -> Vec<ModelFile> {
        let people = self.people.into_iter().flat_map(PeopleModel::files);
        people
            .chain(PET_FILES.into_iter().filter(|_| self.pets))
            .collect()
    }
}

#[derive(Debug, thiserror::Error)]
pub enum ModelError {
    #[error("{}: {source}", path.display())]
    Io { path: PathBuf, source: io::Error },
    #[error("the download failed: {0}")]
    Network(String),
    #[error("{name} is not the file Crema expects; download it again")]
    Different { name: &'static str },
    #[error("cancelled")]
    Cancelled,
}

/// How long to wait to connect, and for more of a download before giving it up for stuck.
const CONNECT: Duration = Duration::from_secs(20);
const STALL: Duration = Duration::from_secs(30);
/// How often in a row a download may fail without getting further.
const TRIES: u32 = 4;
const BLOCK: usize = 64 << 10;

/// The folder of downloaded models.
#[derive(Clone, Debug)]
pub struct ModelStore {
    dir: PathBuf,
    /// Held by the download under way: one that was cancelled may take a while to notice,
    /// and deletes its part, which the next one would be writing.
    downloading: Arc<Mutex<()>>,
}

impl ModelStore {
    pub fn new(dir: PathBuf) -> ModelStore {
        ModelStore {
            dir,
            downloading: Arc::default(),
        }
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    fn path(&self, file: &ModelFile) -> PathBuf {
        self.dir.join(file.name)
    }

    fn part(&self, file: &ModelFile) -> PathBuf {
        self.dir.join(format!("{}.part", file.name))
    }

    /// Whether a file of the right name and length is here. `read` checks what is in it.
    pub fn has(&self, file: &ModelFile) -> bool {
        file.check_name().is_ok()
            && fs::metadata(self.path(file)).is_ok_and(|m| m.is_file() && m.len() == file.bytes)
    }

    /// Every model file that is here.
    pub fn here(&self) -> Vec<ModelFile> {
        EVERY_FILE.into_iter().filter(|f| self.has(f)).collect()
    }

    /// Returns only published model bytes. Discard a damaged copy if it is still ours.
    pub fn read(&self, file: &ModelFile) -> Result<Vec<u8>, ModelError> {
        file.check_name()?;
        let path = self.path(file);
        let io_error = |source| ModelError::Io {
            path: path.clone(),
            source,
        };
        let input = crema_io::open_regular(&path).map_err(io_error)?;
        let stamp = FileStamp::of_file(&input).map_err(io_error)?;
        let mut bytes = Vec::new();
        if stamp.size == file.bytes {
            let len = usize::try_from(stamp.size)
                .map_err(|_| io_error(io::ErrorKind::FileTooLarge.into()))?;
            bytes
                .try_reserve_exact(len)
                .map_err(|e| io_error(io::Error::other(e)))?;
            (&input)
                .take(file.bytes)
                .read_to_end(&mut bytes)
                .map_err(io_error)?;
        }
        if stamp.size != file.bytes
            || bytes.len() as u64 != file.bytes
            || blake3::hash(&bytes).to_hex().as_str() != file.blake3
        {
            if private_dir::check_folder(&self.dir).is_ok()
                && FileStamp::of_file(&input).map_err(io_error)? == stamp
            {
                discard(&path, &input)?;
            }
            return Err(ModelError::Different { name: file.name });
        }
        Ok(bytes)
    }

    pub fn people(&self, model: PeopleModel) -> Result<PeopleModels, ModelError> {
        let [detector, recognizer] = model.files();
        Ok(PeopleModels {
            detector: self.read(&detector)?,
            recognizer: self.read(&recognizer)?,
            recognizer_kind: model.kind(),
        })
    }

    pub fn pets(&self) -> Result<PetModels, ModelError> {
        let [detector, recognizer] = PET_FILES;
        Ok(PetModels {
            detector: self.read(&detector)?,
            recognizer: self.read(&recognizer)?,
        })
    }

    fn removable(&self, kept: &[ModelFile]) -> impl Iterator<Item = PathBuf> {
        EVERY_FILE.into_iter().flat_map(move |file| {
            let model = (!kept.contains(&file)).then(|| self.path(&file));
            std::iter::once(self.part(&file)).chain(model)
        })
    }

    /// Includes incomplete and damaged files which cannot be used as models.
    pub fn has_data(&self) -> bool {
        private_dir::has_files(&self.dir, self.removable(&[]))
    }

    /// Deletes the models that are not among `kept`, and any unfinished download.
    pub fn keep_only(&self, kept: &[ModelFile]) -> Result<(), ModelError> {
        let _alone = self
            .downloading
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        private_dir::remove_files(&self.dir, self.removable(kept)).map_err(|source| {
            ModelError::Io {
                path: self.dir.clone(),
                source,
            }
        })
    }

    /// Fetches `file`, telling `progress` how many bytes of it are here. A dropped
    /// connection is picked up where it broke, also by a later call. The file takes its
    /// name only once all of it is here and is the one published.
    pub fn download(
        &self,
        file: &ModelFile,
        cancel: &AtomicBool,
        mut progress: impl FnMut(u64),
    ) -> Result<(), ModelError> {
        file.check_name()?;
        let _alone = self
            .downloading
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        // A request cancelled while waiting never owned the partial file.
        if cancel.load(Ordering::Relaxed) {
            return Err(ModelError::Cancelled);
        }
        let part = self.part(file);
        let io_error = |source| ModelError::Io {
            path: part.clone(),
            source,
        };
        private_dir::check_folder(&self.dir).map_err(io_error)?;
        private_dir::create(&self.dir).map_err(io_error)?;
        let mut out = crema_io::open_private(&part).map_err(io_error)?;
        out.try_lock().map_err(|e| io_error(e.into()))?;
        if !private_dir::owns(&part, &out).map_err(io_error)? {
            return Err(io_error(io::Error::other("the partial download changed")));
        }
        let received = receive(file, &part, &mut out, cancel, &mut progress);
        match received {
            Err(error @ (ModelError::Cancelled | ModelError::Different { .. })) => {
                discard(&part, &out)?;
                Err(error)
            }
            Err(error) => Err(error),
            Ok(()) => fs::rename(&part, self.path(file)).map_err(io_error),
        }
    }
}

fn receive(
    file: &ModelFile,
    part: &Path,
    out: &mut fs::File,
    cancel: &AtomicBool,
    progress: &mut impl FnMut(u64),
) -> Result<(), ModelError> {
    let io_error = |source| ModelError::Io {
        path: part.to_owned(),
        source,
    };
    let mut have = out.seek(SeekFrom::End(0)).map_err(io_error)?;
    if have > file.bytes {
        out.set_len(0).map_err(io_error)?;
        out.rewind().map_err(io_error)?;
        have = 0;
    }
    progress(have);
    let agent = agent(file.url);
    let mut failures = 0;
    while have < file.bytes {
        let before = have;
        let fetched = fetch(&agent, file, have, cancel, |block| {
            out.write_all(block).map_err(io_error)?;
            have += block.len() as u64;
            progress(have);
            Ok(())
        });
        match fetched {
            Ok(()) => {}
            Err(ModelError::Network(reason)) => {
                failures = if have > before { 1 } else { failures + 1 };
                if failures >= TRIES {
                    return Err(ModelError::Network(reason));
                }
            }
            Err(e) => return Err(e),
        }
    }
    if cancel.load(Ordering::Relaxed) {
        return Err(ModelError::Cancelled);
    }

    // Verify the bytes under the name being published, including any resumed prefix.
    out.sync_all().map_err(io_error)?;
    let before = FileStamp::of_file(out).map_err(io_error)?;
    out.rewind().map_err(io_error)?;
    let mut hash = blake3::Hasher::new();
    let bytes = io::copy(&mut Read::by_ref(out).take(file.bytes), &mut hash).map_err(io_error)?;
    if cancel.load(Ordering::Relaxed) {
        return Err(ModelError::Cancelled);
    }
    if !private_dir::owns(part, out).map_err(io_error)?
        || FileStamp::of_file(out).map_err(io_error)? != before
    {
        return Err(io_error(io::Error::other("the partial download changed")));
    }
    if before.size != file.bytes
        || bytes != file.bytes
        || hash.finalize().to_hex().as_str() != file.blake3
    {
        return Err(ModelError::Different { name: file.name });
    }
    Ok(())
}

fn discard(path: &Path, file: &fs::File) -> Result<(), ModelError> {
    match private_dir::owns(path, file) {
        Ok(true) => remove(path),
        Ok(false) => Ok(()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(source) => Err(ModelError::Io {
            path: path.to_owned(),
            source,
        }),
    }
}

fn remove(path: &Path) -> Result<(), ModelError> {
    match fs::remove_file(path) {
        Err(source) if source.kind() != io::ErrorKind::NotFound => Err(ModelError::Io {
            path: path.to_path_buf(),
            source,
        }),
        _ => Ok(()),
    }
}

/// A client that never leaves HTTPS once `url` is on it, wherever it is redirected.
fn agent(url: &str) -> ureq::Agent {
    ureq::Agent::config_builder()
        .https_only(url.starts_with("https:"))
        .timeout_connect(Some(CONNECT))
        .timeout_recv_response(Some(STALL))
        .timeout_per_read(Some(STALL))
        .tls_config(
            TlsConfig::builder()
                .provider(TlsProvider::Rustls)
                .unversioned_rustls_crypto_provider(Arc::new(rustls_graviola::default_provider()))
                .build(),
        )
        .build()
        .new_agent()
}

/// Hands `file` from byte `from` on to `take` as it arrives, and never more than its length.
fn fetch(
    agent: &ureq::Agent,
    file: &ModelFile,
    from: u64,
    cancel: &AtomicBool,
    mut take: impl FnMut(&[u8]) -> Result<(), ModelError>,
) -> Result<(), ModelError> {
    let network = |e: &dyn ToString| ModelError::Network(e.to_string());
    if cancel.load(Ordering::Relaxed) {
        return Err(ModelError::Cancelled);
    }
    let response = agent
        .get(file.url)
        .header("Range", format!("bytes={from}-"))
        .call()
        .map_err(|e| network(&e))?;
    // A server that ignores the range starts over at the first byte.
    let mut skip = if response.status().as_u16() == 206 {
        0
    } else {
        from
    };
    let mut left = file.bytes - from;
    let mut body = response.into_body().into_reader();
    let mut block = vec![0; BLOCK];
    while left > 0 {
        if cancel.load(Ordering::Relaxed) {
            return Err(ModelError::Cancelled);
        }
        let read = body.read(&mut block).map_err(|e| network(&e))?;
        if read == 0 {
            return Err(network(&"the server stopped early"));
        }
        let skipped = skip.min(read as u64);
        skip -= skipped;
        let fresh = &block[skipped as usize..read];
        let fresh = &fresh[..fresh.len().min(left.try_into().unwrap_or(usize::MAX))];
        take(fresh)?;
        left -= fresh.len() as u64;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::io::{BufRead, BufReader};
    use std::net::{TcpListener, TcpStream};
    use std::thread;

    use super::*;
    use crate::testing::TempDir as Folder;

    /// How the test server treats one request.
    #[derive(Clone, Copy)]
    enum Serve {
        Range,
        /// Announces everything asked for and hangs up after this many bytes.
        HangUpAfter(usize),
        /// Ignores the range and sends the file from its start.
        Whole,
        Status(&'static str),
    }

    /// Serves `body` over real HTTP, one connection for each of `plan`, the last of which
    /// repeats. Returns the address and the ranges asked for so far.
    fn serve(body: Vec<u8>, plan: Vec<Serve>) -> (String, Arc<Mutex<Vec<usize>>>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/model", listener.local_addr().unwrap());
        let asked = Arc::new(Mutex::new(Vec::new()));
        let log = asked.clone();
        thread::spawn(move || {
            for (i, stream) in listener.incoming().enumerate() {
                let how = plan[i.min(plan.len() - 1)];
                let Ok(stream) = stream else { return };
                answer(stream, &body, how, &log);
            }
        });
        (url, asked)
    }

    fn answer(mut stream: TcpStream, body: &[u8], how: Serve, log: &Mutex<Vec<usize>>) {
        let mut from = 0;
        for line in BufReader::new(stream.try_clone().unwrap()).lines() {
            let line = line.unwrap_or_default().to_lowercase();
            if let Some(range) = line.strip_prefix("range: bytes=") {
                from = range.trim_end_matches('-').parse().unwrap();
            }
            if line.is_empty() {
                break;
            }
        }
        log.lock().unwrap().push(from);
        let (status, sent) = match how {
            Serve::Whole => ("200 OK", body),
            Serve::Status(status) => (status, &body[..0]),
            _ => ("206 Partial Content", &body[from..]),
        };
        let cut = match how {
            Serve::HangUpAfter(bytes) => &sent[..bytes.min(sent.len())],
            _ => sent,
        };
        let length = sent.len();
        let _ = write!(
            stream,
            "HTTP/1.1 {status}\r\nContent-Length: {length}\r\nConnection: close\r\n\r\n"
        );
        let _ = stream.write_all(cut);
    }

    impl Folder {
        fn store(&self) -> ModelStore {
            ModelStore::new(self.0.join("models"))
        }

        fn files(&self) -> Vec<String> {
            let mut names: Vec<String> = fs::read_dir(self.0.join("models"))
                .into_iter()
                .flatten()
                .map(|e| e.unwrap().file_name().into_string().unwrap())
                .collect();
            names.sort();
            names
        }
    }

    fn body() -> Vec<u8> {
        (0..300_000u32).map(|i| (i * 7 % 251) as u8).collect()
    }

    fn model(url: String, body: &[u8]) -> ModelFile {
        ModelFile {
            name: "test.onnx",
            url: url.leak(),
            bytes: body.len() as u64,
            blake3: blake3::hash(body).to_hex().to_string().leak(),
            credit: "",
        }
    }

    static GO: AtomicBool = AtomicBool::new(false);

    #[test]
    fn a_download_cancelled_before_it_starts_leaves_another_attempts_progress_alone() {
        let folder = Folder::new("already-cancelled");
        let store = folder.store();
        let file = model("https://example.invalid".into(), b"complete");
        fs::create_dir_all(store.dir()).unwrap();
        fs::write(store.part(&file), b"prefix").unwrap();
        let result = store.download(&file, &AtomicBool::new(true), |_| {});
        assert!(matches!(result, Err(ModelError::Cancelled)));
        assert_eq!(fs::read(store.part(&file)).unwrap(), b"prefix");
    }

    #[test]
    fn a_download_never_truncates_a_linked_file() {
        let folder = Folder::new("linked-part");
        let store = folder.store();
        fs::create_dir_all(store.dir()).unwrap();
        let file = model(String::from("https://example.invalid"), b"model");
        let other = folder.0.join("other");
        fs::write(&other, b"unrelated data").unwrap();
        fs::hard_link(&other, store.part(&file)).unwrap();
        let result = store.download(&file, &GO, |_| {});
        assert_eq!(fs::read(&other).unwrap(), b"unrelated data");
        assert!(matches!(result, Err(ModelError::Io { .. })));
    }

    #[test]
    fn cancellation_at_the_last_progress_update_cannot_install_a_model() {
        let folder = Folder::new("cancel-final");
        let store = folder.store();
        let bytes = body();
        let file = model("https://example.invalid".into(), &bytes);
        fs::create_dir_all(store.dir()).unwrap();
        fs::write(store.part(&file), bytes).unwrap();
        let cancel = AtomicBool::new(false);
        let result = store.download(&file, &cancel, |have| {
            assert_eq!(have, file.bytes);
            cancel.store(true, Ordering::Relaxed);
        });
        assert!(matches!(result, Err(ModelError::Cancelled)));
        assert!(folder.files().is_empty());
    }

    #[test]
    fn only_the_verified_contents_of_the_same_download_can_be_installed() {
        let folder = Folder::new("verify-part");
        let store = folder.store();
        let bytes = body();
        let file = model("https://example.invalid".into(), &bytes);
        let part = store.part(&file);
        let other = folder.0.join("other");
        let mut changed = bytes.clone();
        changed[0] ^= 1;
        fs::create_dir_all(store.dir()).unwrap();
        fs::write(store.path(&file), b"previous version").unwrap();
        for replace in [false, true] {
            fs::write(&part, &bytes).unwrap();
            let result = store.download(&file, &GO, |_| {
                if replace {
                    fs::write(&other, &changed).unwrap();
                    fs::rename(&other, &part).unwrap();
                } else {
                    fs::write(&part, &changed).unwrap();
                }
            });
            assert!(result.is_err());
            assert_eq!(fs::read(store.path(&file)).unwrap(), b"previous version");
            if replace {
                assert!(fs::read(&part).unwrap() == changed);
            } else {
                assert!(!part.exists());
            }
        }
    }

    #[test]
    fn a_replacement_is_left_alone_even_when_the_download_is_cancelled() {
        let folder = Folder::new("cancel-swap");
        let store = folder.store();
        let mut file = model("https://example.invalid".into(), b"complete");
        file.bytes = 10;
        let part = store.part(&file);
        let cancel = AtomicBool::new(false);
        let result = store.download(&file, &cancel, |_| {
            fs::rename(&part, folder.0.join("old")).unwrap();
            fs::write(&part, b"unrelated").unwrap();
            cancel.store(true, Ordering::Relaxed);
        });
        assert!(matches!(result, Err(ModelError::Cancelled)));
        assert_eq!(fs::read(&part).unwrap(), b"unrelated");
        assert!(!store.path(&file).exists());
    }

    #[test]
    fn a_second_store_cannot_take_an_active_download() {
        let folder = Folder::new("competing");
        let store = folder.store();
        let file = model("https://example.invalid".into(), b"whole model");
        fs::create_dir_all(store.dir()).unwrap();
        fs::write(store.part(&file), b"whole model").unwrap();
        store
            .download(&file, &GO, |_| {
                let another = folder.store();
                assert!(another.download(&file, &GO, |_| {}).is_err());
                assert!(!another.has(&file));
            })
            .unwrap();
        assert_eq!(store.read(&file).unwrap(), b"whole model");
    }

    #[test]
    fn a_model_name_cannot_reach_outside_the_download_folder() {
        let folder = Folder::new("bad-name");
        let store = folder.store();
        fs::create_dir_all(store.dir()).unwrap();
        let outside = folder.0.join("original");
        fs::write(&outside, b"do not touch").unwrap();
        let mut file = model("https://example.invalid".into(), b"not the same");
        file.name = "../original";
        assert!(!store.has(&file));
        assert!(store.read(&file).is_err());
        assert_eq!(fs::read(&outside).unwrap(), b"do not touch");
        fs::write(folder.0.join("original.part"), b"not the same").unwrap();
        assert!(store.download(&file, &GO, |_| {}).is_err());
        assert_eq!(fs::read(&outside).unwrap(), b"do not touch");
    }

    #[test]
    fn a_download_arrives_whole_and_reports_its_progress() {
        let folder = Folder::new("whole");
        let (url, _) = serve(body(), vec![Serve::Range]);
        let file = model(url, &body());
        assert!(!folder.store().has(&file));
        let mut seen = Vec::new();
        folder
            .store()
            .download(&file, &GO, |bytes| seen.push(bytes))
            .unwrap();
        assert!(folder.store().has(&file));
        assert_eq!(folder.store().read(&file).unwrap(), body());
        assert_eq!(folder.files(), ["test.onnx"], "no unfinished file is left");
        assert_eq!((seen[0], *seen.last().unwrap()), (0, file.bytes));
        assert!(seen.is_sorted());
    }

    #[test]
    fn a_dropped_connection_is_picked_up_where_it_broke() {
        let folder = Folder::new("dropped");
        let plan = vec![
            Serve::HangUpAfter(100_000),
            Serve::HangUpAfter(50_000),
            Serve::Range,
        ];
        let (url, asked) = serve(body(), plan);
        let file = model(url, &body());
        folder.store().download(&file, &GO, |_| {}).unwrap();
        assert_eq!(folder.store().read(&file).unwrap(), body());
        assert_eq!(*asked.lock().unwrap(), [0, 100_000, 150_000]);
    }

    #[test]
    fn a_server_that_cannot_resume_still_delivers_the_file() {
        let folder = Folder::new("no-resume");
        let (url, _) = serve(body(), vec![Serve::HangUpAfter(100_000), Serve::Whole]);
        let file = model(url, &body());
        folder.store().download(&file, &GO, |_| {}).unwrap();
        assert_eq!(folder.store().read(&file).unwrap(), body());
    }

    #[test]
    fn a_download_that_fails_for_good_resumes_the_next_time() {
        let folder = Folder::new("later");
        let gone = Serve::Status("503 Service Unavailable");
        let mut plan = vec![Serve::HangUpAfter(120_000)];
        plan.extend([gone; TRIES as usize - 1]);
        plan.push(Serve::Range);
        let (url, asked) = serve(body(), plan);
        let file = model(url, &body());
        let error = folder.store().download(&file, &GO, |_| {}).unwrap_err();
        assert!(matches!(error, ModelError::Network(_)), "{error}");
        assert!(!folder.store().has(&file));
        folder.store().download(&file, &GO, |_| {}).unwrap();
        assert_eq!(folder.store().read(&file).unwrap(), body());
        assert_eq!(asked.lock().unwrap().last(), Some(&120_000));
    }

    #[test]
    fn other_bytes_of_the_right_length_are_refused_and_not_kept() {
        let folder = Folder::new("wrong");
        let mut other = body();
        other[12_345] ^= 1;
        let (url, _) = serve(other, vec![Serve::Range]);
        let file = model(url, &body());
        let error = folder.store().download(&file, &GO, |_| {}).unwrap_err();
        assert!(matches!(error, ModelError::Different { .. }), "{error}");
        assert!(folder.files().is_empty(), "{:?}", folder.files());
    }

    #[test]
    fn a_server_that_sends_too_much_is_cut_off_at_the_length() {
        let folder = Folder::new("long");
        let mut long = body();
        long.resize(800_000, 0);
        let (url, _) = serve(long, vec![Serve::Range]);
        let file = model(url, &body());
        let mut most = 0;
        folder
            .store()
            .download(&file, &GO, |bytes| most = most.max(bytes))
            .unwrap();
        assert_eq!(most, file.bytes);
        assert_eq!(folder.store().read(&file).unwrap(), body());
    }

    #[test]
    fn a_cancelled_download_leaves_nothing() {
        let folder = Folder::new("cancelled");
        let (url, _) = serve(body(), vec![Serve::Range]);
        let file = model(url, &body());
        let cancel = AtomicBool::new(false);
        let error = folder
            .store()
            .download(&file, &cancel, |bytes| {
                cancel.store(bytes > 0, Ordering::Relaxed);
            })
            .unwrap_err();
        assert!(matches!(error, ModelError::Cancelled), "{error}");
        assert!(folder.files().is_empty(), "{:?}", folder.files());
    }

    #[test]
    fn a_cancelled_download_does_not_take_the_next_one_along() {
        let folder = Folder::new("overlap");
        let (url, _) = serve(body(), vec![Serve::Range]);
        let file = model(url, &body());
        let store = folder.store();
        let (cancel, begun) = (AtomicBool::new(false), std::sync::mpsc::channel());
        let (next, over) = (std::sync::mpsc::channel(), std::sync::mpsc::channel());
        thread::scope(|s| {
            let (store, file, cancel) = (&store, &file, &cancel);
            s.spawn(move || {
                let error = store
                    .download(file, cancel, |bytes| {
                        if bytes > 0 && !cancel.load(Ordering::Relaxed) {
                            begun.0.send(()).unwrap();
                            // The next one is given time to get into its way.
                            let _ = next.1.recv_timeout(Duration::from_millis(500));
                            cancel.store(true, Ordering::Relaxed);
                        }
                    })
                    .unwrap_err();
                assert!(matches!(error, ModelError::Cancelled), "{error}");
                over.0.send(()).unwrap();
            });
            begun.1.recv().unwrap();
            let mut ended = false;
            let result = store.download(file, &GO, |_| {
                if !ended {
                    let _ = next.0.send(());
                    over.1.recv().unwrap();
                    ended = true;
                }
            });
            result.unwrap();
        });
        assert_eq!(store.read(&file).unwrap(), body());
        assert_eq!(folder.files(), ["test.onnx"]);
    }

    #[test]
    fn finding_a_bad_model_leaves_a_link_to_another_file_alone() {
        let folder = Folder::new("model-link");
        let store = folder.store();
        fs::create_dir_all(store.dir()).unwrap();
        let file = model("https://example.invalid".into(), b"expected");
        let original = folder.0.join("other");
        fs::write(&original, b"differed").unwrap();
        fs::hard_link(&original, store.path(&file)).unwrap();
        assert!(matches!(
            store.read(&file),
            Err(ModelError::Different { .. })
        ));
        assert_eq!(fs::read(&original).unwrap(), b"differed");
        assert_eq!(fs::read(store.path(&file)).unwrap(), b"differed");
    }

    #[test]
    fn a_model_changed_on_disk_is_not_loaded() {
        let folder = Folder::new("changed");
        let store = folder.store();
        let (url, _) = serve(body(), vec![Serve::Range]);
        let file = model(url, &body());
        store.download(&file, &GO, |_| {}).unwrap();
        let mut bytes = body();
        bytes[0] ^= 1;
        fs::write(store.path(&file), &bytes).unwrap();
        let error = store.read(&file).unwrap_err();
        assert!(matches!(error, ModelError::Different { .. }), "{error}");
        fs::write(store.path(&file), b"short").unwrap();
        assert!(!store.has(&file));
    }

    #[test]
    fn cleanup_leaves_a_busy_download_alone_and_can_retry_it() {
        let folder = Folder::new("busy-download");
        let store = folder.store();
        fs::create_dir_all(store.dir()).unwrap();
        let path = store.part(&FACE_DETECTOR);
        let busy = crema_io::open_private(&path).unwrap();
        busy.try_lock().unwrap();
        fs::write(&path, b"in progress").unwrap();
        fs::write(store.path(&SUBJECT), b"old").unwrap();
        let reason = store.keep_only(&[]).unwrap_err().to_string();
        assert!(reason.contains(FACE_DETECTOR.name), "{reason}");
        assert_eq!(fs::read(&path).unwrap(), b"in progress");
        assert!(!store.path(&SUBJECT).exists());
        assert!(store.has_data());
        drop(busy);
        store.keep_only(&[]).unwrap();
        assert!(!path.exists());
        assert!(!store.has_data());
    }

    #[test]
    fn a_linked_models_folder_cannot_redirect_a_download_or_damage_cleanup() {
        let folder = Folder::new("linked-model-folder");
        let store = folder.store();
        let other = folder.0.join("other");
        fs::create_dir(&other).unwrap();
        std::os::unix::fs::symlink(&other, store.dir()).unwrap();
        let file = model("https://example.invalid".into(), b"expected");
        fs::write(store.path(&file), b"mine").unwrap();
        fs::write(store.part(&file), b"expected").unwrap();
        assert!(matches!(
            store.read(&file),
            Err(ModelError::Different { .. })
        ));
        assert!(store.download(&file, &GO, |_| {}).is_err());
        assert_eq!(fs::read(other.join(file.name)).unwrap(), b"mine");
        assert_eq!(fs::read(store.part(&file)).unwrap(), b"expected");
    }

    #[test]
    fn removing_models_keeps_the_ones_still_in_use() {
        let folder = Folder::new("remove");
        let store = folder.store();
        fs::create_dir_all(store.dir()).unwrap();
        for file in [FACE_DETECTOR, SFACE, AURAFACE, PETS, SUBJECT] {
            fs::write(store.path(&file), b"x").unwrap();
        }
        fs::write(store.part(&ANIMAL_DETECTOR), b"x").unwrap();
        fs::write(store.dir().join("mine.txt"), b"x").unwrap();
        store.keep_only(&PeopleModel::Large.files()).unwrap();
        assert_eq!(
            folder.files(),
            ["auraface-v1.onnx", "mine.txt", "yunet-2023mar.onnx"]
        );
    }

    #[test]
    fn nothing_is_wanted_until_it_is_turned_on() {
        let mut chosen = Recognition::default();
        assert!(!chosen.any() && chosen.files().is_empty());
        chosen.pets = true;
        assert_eq!(chosen.files(), PET_FILES);
        chosen.people = Some(PeopleModel::Small);
        assert_eq!(chosen.files().len(), 4);
        for file in EVERY_FILE {
            assert!(file.url.starts_with("https://huggingface.co/"));
            assert_eq!(file.blake3.len(), 64);
        }
    }
}
