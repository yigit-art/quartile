//! Text files that are not UTF-8: `load "old.csv" encoding "windows-1254"`. Only a mark at the start
//! of a file tells its encoding for sure, so without one the script has to name it.
use crate::ast::Part;
use crate::diag::closest;
use crate::parallel;
use encoding_rs::{DecoderResult, Encoding, UTF_8, UTF_16BE, UTF_16LE, WINDOWS_1252, WINDOWS_1254};
use std::borrow::Cow;

const USUAL: [&str; 8] = [
    "utf-16",
    "windows-1250",
    "windows-1251",
    "windows-1252",
    "windows-1254",
    "iso-8859-9",
    "shift_jis",
    "gbk",
];

/// What is wrong with a name that is not one.
pub fn problem(name: &str) -> Option<String> {
    if named(name).is_some() {
        return None;
    }
    Some(match closest(&name.to_lowercase(), USUAL.iter().copied()) {
        Some(near) => format!("did you mean \"{near}\"?"),
        None => "the usual ones are \"utf-16\", \"windows-1252\" for the west of Europe, and \
                 \"windows-1254\" for Turkish"
            .into(),
    })
}

fn named(name: &str) -> Option<&'static Encoding> {
    Encoding::for_label_no_replacement(name.as_bytes())
}

/// The encoding of a file that starts with these bytes. `None` is UTF-8.
pub fn of(start: &[u8], part: &Part) -> Result<Option<&'static Encoding>, String> {
    let marked = Encoding::for_bom(start).map(|b| b.0);
    let Part::Encoding(name) = part else { return Ok(marked.filter(|e| *e != UTF_8)) };
    let said = named(name).ok_or("there is no such encoding")?;
    let both = [UTF_16LE, UTF_16BE];
    match marked {
        Some(mark) if mark != said && !(both.contains(&mark) && both.contains(&said)) => {
            Err(format!("its first bytes say that it is {}, not {name}", mark.name()))
        }
        Some(mark) => Ok(Some(mark)),
        None => Ok(Some(said)),
    }
    .map(|e| e.filter(|e| *e != UTF_8))
}

/// Turns a file into UTF-8, piece by piece.
pub struct Decoder {
    encoding: &'static Encoding,
    decoder: encoding_rs::Decoder,
}

impl Decoder {
    pub fn new(encoding: &'static Encoding) -> Decoder {
        Decoder { encoding, decoder: encoding.new_decoder_with_bom_removal() }
    }

    /// Adds the text of some bytes to `out`.
    pub fn add(&mut self, mut bytes: &[u8], last: bool, out: &mut Vec<u8>) -> Result<(), String> {
        loop {
            let room = self.decoder.max_utf8_buffer_length_without_replacement(bytes.len());
            let before = out.len();
            out.resize(before + room.unwrap_or(1 << 16).clamp(16, 1 << 24), 0);
            let (result, read, written) =
                self.decoder.decode_to_utf8_without_replacement(bytes, &mut out[before..], last);
            out.truncate(before + written);
            bytes = &bytes[read..];
            match result {
                DecoderResult::InputEmpty => return Ok(()),
                DecoderResult::OutputFull => {}
                DecoderResult::Malformed(..) => {
                    return Err(format!("the file is not {} text", self.encoding.name()));
                }
            }
        }
    }
}

/// The text of a whole file.
pub fn text(bytes: Vec<u8>, part: &Part) -> Result<String, String> {
    let Some(encoding) = of(&bytes, part)? else {
        if is_utf8(&bytes) {
            // SAFETY: every part of it is.
            return Ok(unsafe { String::from_utf8_unchecked(bytes) });
        }
        return String::from_utf8(bytes).map_err(|e| {
            let at = e.utf8_error().valid_up_to();
            not_utf8(e.as_bytes(), at, 1)
        });
    };
    let mut out = Vec::with_capacity(bytes.len());
    Decoder::new(encoding).add(&bytes, true, &mut out)?;
    Ok(String::from_utf8(out).expect("decoders give UTF-8"))
}

/// Looks at parts on all cores. Each begins with the first byte of a character.
fn is_utf8(bytes: &[u8]) -> bool {
    const PART: usize = 1 << 20;
    let goes_on = |b: &u8| *b & 0xC0 == 0x80;
    let start = |i: usize| {
        let at = bytes.len().min(i * PART);
        at + bytes[at..].iter().take(3).take_while(|b| goes_on(b)).count()
    };
    parallel::tasks(bytes.len().div_ceil(PART), |i| {
        let from = if i == 0 { 0 } else { start(i) };
        std::str::from_utf8(&bytes[from..start(i + 1)]).is_ok()
    })
    .into_iter()
    .all(|fine| fine)
}

/// What to say of a file that is not UTF-8. `at` is the first bad byte, and `line` where `bytes`
/// start.
pub fn not_utf8(bytes: &[u8], at: usize, line: usize) -> String {
    let start = bytes[..at].iter().rposition(|b| *b == b'\n').map_or(0, |i| i + 1);
    let end = bytes[at..].iter().position(|b| *b == b'\n').map_or(bytes.len(), |i| at + i);
    let line = line + bytes[..at].iter().filter(|b| **b == b'\n').count();
    let mut out = format!("the file is not UTF-8 text (first bad character on line {line})");
    // The words around it show a person which one is right.
    let shown = start.max(at.saturating_sub(20))..end.min(at + 20);
    let read = |e: &'static Encoding| -> Option<Cow<str>> {
        let text = e.decode_without_bom_handling_and_without_replacement(&bytes[shown.clone()])?;
        (!text.trim_end().contains(char::is_control)).then_some(text)
    };
    let say = |e: &'static Encoding, text: &str| {
        format!("`encoding \"{}\"` reads `{}`", e.name().to_lowercase(), text.trim())
    };
    if let (Some(west), Some(turkish)) = (read(WINDOWS_1252), read(WINDOWS_1254)) {
        out += &format!("; after the name, {}", say(WINDOWS_1252, &west));
        if west != turkish {
            out += &format!(", and {}", say(WINDOWS_1254, &turkish));
        }
    } else {
        out += "; name its encoding after the file, as in `encoding \"windows-1252\"`";
    }
    out
}
