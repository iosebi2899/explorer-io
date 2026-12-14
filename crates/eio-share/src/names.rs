//! File-name helpers: upload sanitizing, unique targets, Content-Disposition,
//! MIME types, HTML escaping and HTTP/ZIP dates.

use std::time::{SystemTime, UNIX_EPOCH};

const MAX_NAME_CHARS: usize = 180;

/// Turns a client-supplied file name into a safe Windows file name.
///
/// Strips directories, replaces `<>:"/\|?*` and control characters with `_`, trims
/// leading spaces and trailing dots/spaces, defuses reserved device names
/// (`CON`, `NUL`, `COM1`, ...) and limits the length while keeping the extension.
pub fn sanitize_upload_name(raw: &str) -> String {
    let base = raw.rsplit(['/', '\\']).next().unwrap_or("");
    let replaced: String = base
        .chars()
        .map(|c| {
            if c.is_control() || matches!(c, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*') {
                '_'
            } else {
                c
            }
        })
        .collect();
    let mut name = replaced
        .trim_start_matches(' ')
        .trim_end_matches(['.', ' '])
        .to_string();

    if name.chars().count() > MAX_NAME_CHARS {
        let (stem, ext) = split_ext(&name);
        let ext = if ext.chars().count() <= 16 { ext } else { "" };
        let keep = MAX_NAME_CHARS.saturating_sub(ext.chars().count());
        let stem: String = stem.chars().take(keep).collect();
        name = format!("{}{}", stem.trim_end_matches(['.', ' ']), ext);
    }

    if name.is_empty() {
        return "upload".to_string();
    }

    let stem_upper = name
        .split('.')
        .next()
        .unwrap_or("")
        .trim_end_matches(' ')
        .to_ascii_uppercase();
    let reserved = matches!(stem_upper.as_str(), "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$")
        || ((stem_upper.starts_with("COM") || stem_upper.starts_with("LPT"))
            && stem_upper.len() == 4
            && stem_upper.as_bytes()[3].is_ascii_digit())
        || ((stem_upper.starts_with("COM") || stem_upper.starts_with("LPT"))
            && matches!(&stem_upper[3..], "\u{b9}" | "\u{b2}" | "\u{b3}"));
    if reserved {
        name.insert(0, '_');
    }
    name
}

/// Splits `name.ext` into (`name`, `.ext`). Names starting with a dot have no extension.
pub fn split_ext(name: &str) -> (&str, &str) {
    match name.rfind('.') {
        Some(i) if i > 0 => (&name[..i], &name[i..]),
        _ => (name, ""),
    }
}

/// `name`, `name (2).ext`, `name (3).ext`, ... for attempt 1, 2, 3, ...
pub fn numbered(name: &str, n: u32) -> String {
    if n <= 1 {
        return name.to_string();
    }
    let (stem, ext) = split_ext(name);
    format!("{stem} ({n}){ext}")
}

/// RFC 5987/6266 `attr-char`: safe in `filename*` and in URL path segments.
fn is_attr_char(b: u8) -> bool {
    b.is_ascii_alphanumeric()
        || matches!(b, b'!' | b'#' | b'$' | b'&' | b'+' | b'-' | b'.' | b'^' | b'_' | b'`' | b'|' | b'~')
}

/// Percent-encodes everything outside `attr-char` (UTF-8 bytes).
pub fn pct_encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len() * 3);
    for &b in s.as_bytes() {
        if is_attr_char(b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// Decodes `%XX` sequences (invalid sequences are kept literally).
pub fn pct_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let (Some(h), Some(l)) = (hex(bytes[i + 1]), hex(bytes[i + 2])) {
                out.push(h * 16 + l);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

/// `attachment; filename="ascii fallback"; filename*=UTF-8''<pct-encoded>`.
///
/// iOS Safari and Android Chrome both honour `filename*`, so Georgian or emoji names
/// arrive intact; the ASCII fallback only matters for ancient clients.
pub fn content_disposition(name: &str) -> String {
    let fallback: String = name
        .chars()
        .map(|c| {
            if c.is_ascii() && !c.is_ascii_control() && !matches!(c, '"' | '\\' | '%' | ';') {
                c
            } else {
                '_'
            }
        })
        .collect();
    format!("attachment; filename=\"{fallback}\"; filename*=UTF-8''{}", pct_encode(name))
}

/// Escapes text for HTML element content and attribute values.
pub fn html_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 8);
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(c),
        }
    }
    out
}

/// Lower-case extension without the dot.
pub fn ext_lower(name: &str) -> String {
    let (_, ext) = split_ext(name);
    ext.trim_start_matches('.').to_ascii_lowercase()
}

/// MIME type by extension. Unknown types are `application/octet-stream`.
pub fn mime_for(name: &str) -> &'static str {
    match ext_lower(name).as_str() {
        "jpg" | "jpeg" | "jfif" => "image/jpeg",
        "png" => "image/png",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "heic" => "image/heic",
        "heif" => "image/heif",
        "avif" => "image/avif",
        "bmp" => "image/bmp",
        "tif" | "tiff" => "image/tiff",
        "svg" => "image/svg+xml",
        "ico" => "image/x-icon",
        "dng" => "image/x-adobe-dng",
        "mp4" | "m4v" => "video/mp4",
        "mov" => "video/quicktime",
        "webm" => "video/webm",
        "mkv" => "video/x-matroska",
        "avi" => "video/x-msvideo",
        "wmv" => "video/x-ms-wmv",
        "3gp" => "video/3gpp",
        "mp3" => "audio/mpeg",
        "m4a" => "audio/mp4",
        "aac" => "audio/aac",
        "wav" => "audio/wav",
        "flac" => "audio/flac",
        "ogg" | "oga" => "audio/ogg",
        "opus" => "audio/opus",
        "pdf" => "application/pdf",
        "txt" | "log" | "md" | "ini" | "cfg" => "text/plain; charset=utf-8",
        "csv" => "text/csv; charset=utf-8",
        "json" => "application/json",
        "xml" => "application/xml",
        "html" | "htm" => "text/html; charset=utf-8",
        "zip" => "application/zip",
        "7z" => "application/x-7z-compressed",
        "rar" => "application/vnd.rar",
        "gz" => "application/gzip",
        "tar" => "application/x-tar",
        "doc" => "application/msword",
        "docx" => "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
        "xls" => "application/vnd.ms-excel",
        "xlsx" => "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
        "ppt" => "application/vnd.ms-powerpoint",
        "pptx" => "application/vnd.openxmlformats-officedocument.presentationml.presentation",
        "epub" => "application/epub+zip",
        "apk" => "application/vnd.android.package-archive",
        "ics" => "text/calendar",
        "vcf" => "text/vcard",
        _ => "application/octet-stream",
    }
}

/// Formats where deflate would only burn CPU (already compressed).
pub fn is_precompressed(name: &str) -> bool {
    matches!(
        ext_lower(name).as_str(),
        "jpg" | "jpeg" | "jfif" | "png" | "gif" | "webp" | "heic" | "heif" | "avif"
            | "mp4" | "m4v" | "mov" | "webm" | "mkv" | "avi" | "wmv" | "3gp"
            | "mp3" | "m4a" | "aac" | "flac" | "ogg" | "oga" | "opus"
            | "zip" | "7z" | "rar" | "gz" | "tgz" | "xz" | "bz2" | "zst" | "cab"
            | "docx" | "xlsx" | "pptx" | "epub" | "apk" | "jar" | "msi"
    )
}

/// Human-readable size, e.g. `1.4 MB`.
pub fn human_size(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    if bytes < 1024 {
        return format!("{bytes} B");
    }
    let mut v = bytes as f64;
    let mut u = 0;
    while v >= 1024.0 && u < UNITS.len() - 1 {
        v /= 1024.0;
        u += 1;
    }
    if v >= 100.0 {
        format!("{v:.0} {}", UNITS[u])
    } else {
        format!("{v:.1} {}", UNITS[u])
    }
}

/// Civil date (UTC) from seconds since the Unix epoch:
/// (year, month, day, hour, minute, second, weekday 0=Sunday).
pub fn civil(secs: i64) -> (i64, u32, u32, u32, u32, u32, u32) {
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    let weekday = ((days + 4).rem_euclid(7)) as u32;
    // Howard Hinnant's days_from_civil inverse.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let y = if m <= 2 { y + 1 } else { y };
    (
        y,
        m,
        d,
        (rem / 3600) as u32,
        ((rem % 3600) / 60) as u32,
        (rem % 60) as u32,
        weekday,
    )
}

pub fn unix_secs(t: SystemTime) -> i64 {
    match t.duration_since(UNIX_EPOCH) {
        Ok(d) => d.as_secs() as i64,
        Err(e) => -(e.duration().as_secs() as i64),
    }
}

/// IMF-fixdate, e.g. `Sun, 06 Nov 1994 08:49:37 GMT`.
pub fn http_date(t: SystemTime) -> String {
    const DAYS: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    let (y, mo, d, h, mi, s, wd) = civil(unix_secs(t));
    format!(
        "{}, {:02} {} {:04} {:02}:{:02}:{:02} GMT",
        DAYS[wd as usize],
        d,
        MONTHS[(mo - 1) as usize],
        y,
        h,
        mi,
        s
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitize() {
        assert_eq!(sanitize_upload_name("photo.jpg"), "photo.jpg");
        assert_eq!(sanitize_upload_name("..\\..\\Windows/evil.exe"), "evil.exe");
        assert_eq!(sanitize_upload_name("a:b?c*.txt"), "a_b_c_.txt");
        assert_eq!(sanitize_upload_name("<x>|\"y\".txt"), "_x___y_.txt");
        assert_eq!(sanitize_upload_name("name. . "), "name");
        assert_eq!(sanitize_upload_name("  lead.txt"), "lead.txt");
        assert_eq!(sanitize_upload_name("CON"), "_CON");
        assert_eq!(sanitize_upload_name("con.txt"), "_con.txt");
        assert_eq!(sanitize_upload_name("COM1.log"), "_COM1.log");
        assert_eq!(sanitize_upload_name("lpt9"), "_lpt9");
        assert_eq!(sanitize_upload_name("COMPUTER.txt"), "COMPUTER.txt");
        assert_eq!(sanitize_upload_name(""), "upload");
        assert_eq!(sanitize_upload_name("..."), "upload");
        assert_eq!(sanitize_upload_name("dir/"), "upload");
        assert_eq!(sanitize_upload_name("ფოტო 😀.jpg"), "ფოტო 😀.jpg");
        assert_eq!(sanitize_upload_name("tab\there.txt"), "tab_here.txt");
        let long = format!("{}.jpeg", "x".repeat(400));
        let s = sanitize_upload_name(&long);
        assert_eq!(s.chars().count(), MAX_NAME_CHARS);
        assert!(s.ends_with(".jpeg"));
    }

    #[test]
    fn numbering() {
        assert_eq!(numbered("a.jpg", 1), "a.jpg");
        assert_eq!(numbered("a.jpg", 2), "a (2).jpg");
        assert_eq!(numbered("archive", 3), "archive (3)");
        assert_eq!(numbered(".env", 2), ".env (2)");
    }

    #[test]
    fn disposition() {
        assert_eq!(
            content_disposition("ფოტო.jpg"),
            "attachment; filename=\"____.jpg\"; filename*=UTF-8''%E1%83%A4%E1%83%9D%E1%83%A2%E1%83%9D.jpg"
        );
        assert_eq!(
            content_disposition("a \"b\".txt"),
            "attachment; filename=\"a _b_.txt\"; filename*=UTF-8''a%20%22b%22.txt"
        );
        assert_eq!(pct_decode("%E1%83%A4x%2"), "ფx%2");
    }

    #[test]
    fn escape() {
        assert_eq!(html_escape("<a href=\"x\">R&D's</a>"), "&lt;a href=&quot;x&quot;&gt;R&amp;D&#39;s&lt;/a&gt;");
    }

    #[test]
    fn dates() {
        let t = UNIX_EPOCH + std::time::Duration::from_secs(784_111_777);
        assert_eq!(http_date(t), "Sun, 06 Nov 1994 08:49:37 GMT");
        assert_eq!(civil(0), (1970, 1, 1, 0, 0, 0, 4));
    }
}
