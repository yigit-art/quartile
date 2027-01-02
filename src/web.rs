//! Files at web addresses. A copy is kept on this computer, and every run asks
//! the server whether the file is still the same.
use crate::files::Format;
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::time::{Duration, SystemTime};
use ureq::config::Config;
use ureq::tls::{RootCerts, TlsConfig};
use ureq::{Agent, Error};

/// Copies that nobody asked for in this time are deleted.
const KEPT: Duration = Duration::from_secs(30 * 24 * 60 * 60);

/// Whether a copy is good enough without asking the server, for suggestions
/// while someone is writing.
pub static ANY_COPY: AtomicBool = AtomicBool::new(false);

/// What the server said about a copy: the ending that says its format, and
/// what it needs to tell whether the file has changed.
#[derive(Default)]
struct About {
    ending: String,
    tag: String,
    changed: String,
}

/// Gets the file at an address, and returns where its copy is.
pub fn copy(address: &str) -> Result<PathBuf, String> {
    let folder = folder().ok_or("there is no folder to keep a copy in; set QUARTILE_CACHE")?;
    make(&folder).map_err(|e| format!("cannot make {}: {e}", folder.display()))?;
    let name = format!("{:016x}", number(address));
    let notes = folder.join(format!("{name}.about"));
    let old = read_about(&notes, address)
        .map(|about| (folder.join(format!("{name}.{}", about.ending)), about))
        .filter(|(path, _)| path.is_file());
    if let Some((path, _)) = &old
        && ANY_COPY.load(Relaxed)
    {
        return Ok(path.clone());
    }

    let agent = agent(address);
    let mut request = agent.get(address);
    if let Some((_, about)) = &old {
        for (header, value) in
            [("If-None-Match", &about.tag), ("If-Modified-Since", &about.changed)]
        {
            if !value.is_empty() {
                request = request.header(header, value);
            }
        }
    }
    let answer = request.call().map_err(|e| explain(address, e))?;
    if let (304, Some((path, _))) = (answer.status().as_u16(), &old) {
        // A new date on the notes says that the copy is still in use.
        let _ = File::options().write(true).open(&notes).map(|f| f.set_modified(SystemTime::now()));
        return Ok(path.clone());
    }
    let header = |name: &str| {
        let value = answer.headers().get(name).and_then(|v| v.to_str().ok());
        value.unwrap_or_default().to_string()
    };
    let kind = header("content-type").to_lowercase();
    let mut about = About {
        ending: ending(address, &kind).ok_or_else(|| a_page(address))?,
        tag: header("etag"),
        changed: header("last-modified"),
    };
    let failed = |e: io::Error| format!("the download did not finish: {e}");
    // Another run may be reading the copy, so a new one takes its place at once.
    let unfinished = folder.join(format!("{name}.{}.unfinished", std::process::id()));
    let mut file = File::create(&unfinished).map_err(failed)?;
    let saved = io::copy(&mut answer.into_body().into_reader(), &mut file);
    drop(file);
    // Some servers send a compressed file as it is, and others unpack it on the way.
    let mut first = [0; 2];
    let is_gzip = File::open(&unfinished).and_then(|mut f| f.read_exact(&mut first)).is_ok()
        && first == [0x1f, 0x8b];
    if is_gzip {
        about.ending += ".gz";
    }
    let path = folder.join(format!("{name}.{}", about.ending));
    let saved = saved.and_then(|_| {
        // Without its notes, a copy is not used.
        let _ = fs::remove_file(&notes);
        fs::rename(&unfinished, &path)?;
        let text = [address, &about.ending, &about.tag, &about.changed].join("\n");
        File::create(&notes)?.write_all(text.as_bytes())
    });
    if let Err(e) = saved {
        let _ = fs::remove_file(&unfinished);
        return Err(failed(e));
    }
    delete_old(&folder);
    Ok(path)
}

/// Chooses what does the encryption.
fn provider() {
    // This only fails if it was done before.
    #[allow(deprecated)]
    let _ = rustls::crypto::ring::default_provider().install_default();
}

/// Secure connections that trust who this computer trusts.
pub fn security() -> Result<rustls::ClientConfig, String> {
    use rustls_platform_verifier::ConfigVerifierExt;
    provider();
    rustls::ClientConfig::with_platform_verifier().map_err(|e| e.to_string())
}

/// An address that starts securely may not lead to one that is not.
fn agent(address: &str) -> Agent {
    provider();
    let tls = TlsConfig::builder().root_certs(RootCerts::PlatformVerifier).build();
    Config::builder()
        .tls_config(tls)
        .https_only(address.to_lowercase().starts_with("https:"))
        .user_agent(concat!("quartile/", env!("CARGO_PKG_VERSION")))
        .timeout_resolve(Some(Duration::from_secs(15)))
        .timeout_connect(Some(Duration::from_secs(15)))
        .timeout_recv_response(Some(Duration::from_secs(60)))
        .build()
        .into()
}

/// Where copies are.
pub fn folder() -> Option<PathBuf> {
    let from = |name: &str| std::env::var_os(name).filter(|v| !v.is_empty()).map(PathBuf::from);
    if let Some(own) = from("QUARTILE_CACHE") {
        return Some(own);
    }
    let all = if cfg!(windows) {
        from("LOCALAPPDATA")
    } else if cfg!(target_os = "macos") {
        from("HOME").map(|home| home.join("Library/Caches"))
    } else {
        from("XDG_CACHE_HOME").or_else(|| from("HOME").map(|home| home.join(".cache")))
    };
    Some(all?.join("quartile"))
}

/// Copies can come from addresses that are secret, so only their owner can open a new folder.
pub fn make(folder: &Path) -> io::Result<()> {
    let mut maker = fs::DirBuilder::new();
    maker.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut maker, 0o700);
    maker.create(folder)
}

/// FNV-1a, which is the same in every version.
fn number(text: &str) -> u64 {
    text.bytes().fold(0xcbf2_9ce4_8422_2325, |h, b| (h ^ b as u64).wrapping_mul(0x100_0000_01b3))
}

fn read_about(notes: &Path, address: &str) -> Option<About> {
    let text = fs::read_to_string(notes).ok()?;
    let mut lines = text.split('\n').map(str::to_string);
    (lines.next()? == address).then_some(())?;
    Some(About { ending: lines.next()?, tag: lines.next()?, changed: lines.next()? })
}

/// Which format a file has: by its name, or else by what the server says.
/// `None` for a page to look at.
fn ending(address: &str, kind: &str) -> Option<String> {
    let path = address.split(['?', '#']).next().unwrap_or_default();
    let name = path.splitn(4, '/').nth(3).unwrap_or_default();
    let name = name.strip_suffix(".gz").or(name.strip_suffix(".GZ")).unwrap_or(name);
    let named = Path::new(name).extension().map(|e| e.to_string_lossy().to_lowercase());
    let named = named.filter(|e| {
        matches!(e.as_str(), "csv" | "tsv") || Format::of(Path::new(name)) != Format::Csv
    });
    if kind.starts_with("text/html") {
        return None;
    }
    Some(named.unwrap_or_else(|| {
        let kinds = [
            ("parquet", "parquet"),
            ("ndjson", "jsonl"),
            ("jsonl", "jsonl"),
            ("json", "json"),
            ("spreadsheetml", "xlsx"),
            ("ms-excel", "xls"),
            ("tab-separated", "tsv"),
        ];
        let found = kinds.iter().find(|(part, _)| kind.contains(part));
        found.map_or("csv", |(_, ending)| ending).to_string()
    }))
}

fn a_page(address: &str) -> String {
    let mut message = "this is the address of a web page, not of a file".to_string();
    if let Some(rest) = address.strip_prefix("https://github.com/")
        && let Some((repository, file)) = rest.split_once("/blob/")
    {
        message += &format!("; try https://raw.githubusercontent.com/{repository}/{file}");
    }
    message
}

fn explain(address: &str, e: Error) -> String {
    let host = address.split('/').nth(2).unwrap_or_default();
    match e {
        Error::StatusCode(404 | 410) => "there is no file at this address".into(),
        Error::StatusCode(401 | 403) => format!("{host} does not let everyone read this file"),
        Error::StatusCode(code) => format!("{host} answered with error {code}"),
        Error::HostNotFound => {
            format!("cannot find {host}; check the address and your connection")
        }
        Error::BadUri(_) | Error::Http(_) => "this is not a complete web address".into(),
        Error::RequireHttpsOnly(_) => {
            format!("{host} leads from this secure address to one that is not secure")
        }
        Error::Timeout(_) => format!("{host} does not answer"),
        e => format!("cannot reach {host}: {e}"),
    }
}

/// Deletes copies that were not used for a long time.
fn delete_old(folder: &Path) {
    let is_old = |path: &Path| {
        let changed = fs::metadata(path).and_then(|m| m.modified()).ok();
        changed.and_then(|t| t.elapsed().ok()).is_some_and(|age| age > KEPT)
    };
    for entry in fs::read_dir(folder).into_iter().flatten().flatten() {
        let notes = entry.path();
        if notes.extension().is_some_and(|e| e == "about")
            && is_old(&notes)
            && let Ok(text) = fs::read_to_string(&notes)
            && let Some(ending) = text.split('\n').nth(1)
        {
            let _ = fs::remove_file(notes.with_extension(ending));
            let _ = fs::remove_file(&notes);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::ending;

    #[test]
    fn formats_come_from_the_name_or_the_server() {
        let of = |address, kind| ending(address, kind);
        assert_eq!(of("https://a.org/x.CSV?y=z.json", "").as_deref(), Some("csv"));
        assert_eq!(of("https://a.org/x.parquet#top", "text/plain").as_deref(), Some("parquet"));
        assert_eq!(of("https://a.org/list?as=json", "application/json").as_deref(), Some("json"));
        assert_eq!(of("https://a.org", "text/csv; charset=utf-8").as_deref(), Some("csv"));
        assert_eq!(of("https://a.org/export.php", "text/plain").as_deref(), Some("csv"));
        assert_eq!(of("https://a.org/x.tsv.gz", "application/gzip").as_deref(), Some("tsv"));
        assert_eq!(of("https://a.org/x.csv", "text/html"), None);
    }
}
