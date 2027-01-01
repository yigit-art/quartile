//! Programs that run without Quartile being installed: a copy of this program
//! with a script at its end. When it starts, it finds the script and runs it.
use quartile::import;
use std::collections::HashMap;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

/// The end of the file: the script, its name, both lengths, and this.
const MARK: &[u8; 16] = b"QUARTILE PROGRAM";
const TAIL: u64 = 32;

/// Text in every copy of Quartile that can start a script this way.
const ABOUT: &[u8] = crate::PROGRAM_HELP.as_bytes();

pub struct Script {
    pub name: String,
    pub text: String,
    pub files: HashMap<PathBuf, String>,
    /// The size of the program without the script.
    size: u64,
}

/// The script at the end of a program, if it has one.
pub fn script_in(program: &Path) -> Option<Script> {
    let mut file = File::open(program).ok()?;
    let end = file.metadata().ok()?.len().checked_sub(TAIL)?;
    let mut tail = [0; TAIL as usize];
    file.seek(SeekFrom::Start(end)).ok()?;
    file.read_exact(&mut tail).ok()?;
    if tail[16..] != MARK[..] {
        return None;
    }
    let length = |at: usize| u64::from_le_bytes(tail[at..at + 8].try_into().unwrap());
    let (text, name) = (length(0), length(8));
    let size = end.checked_sub(text.checked_add(name)?)?;
    file.seek(SeekFrom::Start(size)).ok()?;
    let mut read = |n: u64| {
        let mut bytes = vec![0; n as usize];
        file.read_exact(&mut bytes).ok()?;
        String::from_utf8(bytes).ok()
    };
    let (all, name) = (read(text)?, read(name)?);
    // The script, and then the name and text of each file that it imports from. No text has a 0.
    let mut parts = all.split('\0').map(str::to_string);
    let text = parts.next()?;
    let mut files = HashMap::new();
    while let (Some(name), Some(text)) = (parts.next(), parts.next()) {
        files.insert(PathBuf::from(name), text);
    }
    Some(Script { name, text, files, size })
}

/// Writes a program that runs a script. `base` is the copy of Quartile to use,
/// which can be one for another system.
pub fn build(script: &Path, base: Option<&Path>, out: Option<&Path>) -> Result<PathBuf, String> {
    let here = std::env::current_exe().map_err(|e| format!("cannot find this program: {e}"))?;
    let base = base.unwrap_or(&here);
    let unreadable = |path: &Path, e| format!("cannot read {}: {e}", path.display());
    let mut program = std::fs::read(base).map_err(|e| unreadable(base, e))?;
    if let Some(old) = script_in(base) {
        program.truncate(old.size as usize);
    }
    if !program.windows(ABOUT.len()).any(|w| w == ABOUT) {
        return Err(format!("{} is not a copy of Quartile 0.6 or newer", base.display()));
    }
    let mut text = std::fs::read_to_string(script).map_err(|e| unreadable(script, e))?;
    let name = script.file_name().unwrap_or_default().to_string_lossy();
    let folder = script.parent().unwrap_or(Path::new(""));
    let whole = import::read(&script.display().to_string(), &text, folder)?;
    for (name, more) in whole.others() {
        text += &format!("\0{name}\0{more}");
    }
    if text.split('\0').count() != 1 + 2 * whole.others().len() {
        return Err("a script in a program cannot have a 0 byte in its text".into());
    }
    let for_windows = program.starts_with(b"MZ");
    let mut out = out.map_or_else(|| PathBuf::from(script.file_stem().unwrap()), Path::to_path_buf);
    if for_windows && out.extension().is_none_or(|e| !e.eq_ignore_ascii_case("exe")) {
        out.as_mut_os_string().push(".exe");
    }
    program.extend_from_slice(text.as_bytes());
    program.extend_from_slice(name.as_bytes());
    program.extend_from_slice(&(text.len() as u64).to_le_bytes());
    program.extend_from_slice(&(name.len() as u64).to_le_bytes());
    program.extend_from_slice(MARK);
    let failed = |e: std::io::Error| format!("cannot write {}: {e}", out.display());
    // A program that is running cannot be written to, but it can be replaced.
    let mut unfinished = out.clone();
    unfinished.as_mut_os_string().push(".unfinished");
    std::fs::write(&unfinished, program).map_err(failed)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let all = std::fs::Permissions::from_mode(0o755);
        std::fs::set_permissions(&unfinished, all).map_err(failed)?;
    }
    std::fs::rename(&unfinished, &out).map_err(|e| {
        let _ = std::fs::remove_file(&unfinished);
        failed(e)
    })?;
    Ok(out)
}
