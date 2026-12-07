//! pdfcheck: point it at a website or a folder, get a one-page report on PDF accessibility structure.
//! It checks structure only. It cannot tell you a PDF is accessible. See the README.

use lopdf::{Document, Object};
use std::collections::{HashSet, VecDeque};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::Duration;

const MAX_PAGES: usize = 60;
const MAX_PDFS: usize = 100;
const MAX_PDF_BYTES: u64 = 30 * 1024 * 1024;
const DELAY_MS: u64 = 300;
const UA: &str = "pdfcheck/0.1 (+https://github.com/yksanjo/pdfcheck)";

struct Finding {
    name: String,
    pages: usize,
    problems: Vec<&'static str>,
    unreadable: Option<String>,
}

fn main() {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    let html = take_flag(&mut args, "--html");
    let _md = take_flag(&mut args, "--md");
    if args.is_empty() || args.iter().any(|a| a == "-h" || a == "--help") {
        eprintln!("pdfcheck {}\n\nUsage: pdfcheck <website-url | folder> [--html]\n\nPrints a one-page report to the screen (markdown by default).\nSave it with:  pdfcheck https://example.org > report.md\nStructure checks only. It cannot confirm a PDF is accessible. See the README.", env!("CARGO_PKG_VERSION"));
        std::process::exit(if args.is_empty() { 2 } else { 0 });
    }
    let target = args[0].clone();
    let (findings, source, notes) = if target.starts_with("http://") || target.starts_with("https://") {
        scan_site(&target)
    } else {
        if !Path::new(&target).is_dir() {
            eprintln!("'{target}' is not a folder or a web address (start web addresses with https://).");
            std::process::exit(2);
        }
        scan_folder(Path::new(&target))
    };
    let out = if html { render_html(&findings, &source, &notes) } else { render_md(&findings, &source, &notes) };
    print!("{out}");
}

fn take_flag(args: &mut Vec<String>, f: &str) -> bool {
    let n = args.len();
    args.retain(|a| a != f);
    n != args.len()
}

// ---------- analysis ----------

fn analyze(name: &str, bytes: &[u8]) -> Finding {
    let mut f = Finding { name: name.to_string(), pages: 0, problems: vec![], unreadable: None };
    let doc = match Document::load_mem(bytes) {
        Ok(d) => d,
        Err(e) => {
            f.unreadable = Some(format!("{e}").chars().take(80).collect());
            return f;
        }
    };
    if doc.is_encrypted() {
        f.unreadable = Some("encrypted".into());
        return f;
    }
    let pages = doc.get_pages();
    f.pages = pages.len();
    let catalog = match doc.catalog() {
        Ok(c) => c,
        Err(_) => {
            f.unreadable = Some("no document catalog".into());
            return f;
        }
    };
    let get = |d: &lopdf::Dictionary, k: &[u8]| -> Option<Object> {
        d.get(k).ok().map(|o| match o {
            Object::Reference(id) => doc.get_object(*id).cloned().unwrap_or(Object::Null),
            o => o.clone(),
        })
    };
    let marked = matches!(get(catalog, b"MarkInfo"), Some(Object::Dictionary(ref d)) if matches!(d.get(b"Marked"), Ok(Object::Boolean(true))));
    let has_tree = catalog.get(b"StructTreeRoot").is_ok();
    if !(marked && has_tree) {
        f.problems.push("not tagged (no heading, list or reading-order structure for screen readers)");
    }
    if get(catalog, b"Lang").map(|o| match o { Object::String(s, _) => s.is_empty(), _ => true }).unwrap_or(true) {
        f.problems.push("no document language set");
    }
    let title_ok = doc
        .trailer
        .get(b"Info")
        .ok()
        .and_then(|i| match i { Object::Reference(id) => doc.get_object(*id).ok(), _ => None })
        .and_then(|o| o.as_dict().ok())
        .and_then(|d| d.get(b"Title").ok())
        .map(|t| matches!(t, Object::String(s, _) if !s.iter().all(|b| b.is_ascii_whitespace())))
        .unwrap_or(false);
    if !title_ok {
        f.problems.push("no document title");
    } else {
        let show = matches!(get(catalog, b"ViewerPreferences"), Some(Object::Dictionary(ref d)) if matches!(d.get(b"DisplayDocTitle"), Ok(Object::Boolean(true))));
        if !show {
            f.problems.push("title is set but not shown in the window title bar");
        }
    }
    // text layer: scanned pages have no text operators
    let mut with_text = 0;
    let mut checked = 0;
    for (_, id) in pages.iter().take(5) {
        checked += 1;
        if let Ok(c) = doc.get_page_content(*id) {
            if c.windows(3).any(|w| w == b" Tj" || w == b"\nTj" || w == b")Tj") || c.windows(2).any(|w| w == b"TJ") {
                with_text += 1;
            }
        }
    }
    if checked > 0 && with_text == 0 {
        f.problems.push("looks scanned (no text layer, so a screen reader reads nothing)");
    }
    if f.pages >= 10 && catalog.get(b"Outlines").is_err() {
        f.problems.push("10+ pages with no bookmarks");
    }
    // form fields without labels
    if let Some(Object::Dictionary(af)) = get(catalog, b"AcroForm") {
        if let Ok(Object::Array(fields)) = af.get(b"Fields").map(|o| o.clone()) {
            let missing = fields
                .iter()
                .filter_map(|o| if let Object::Reference(id) = o { doc.get_object(*id).ok()?.as_dict().ok().map(|d| d.get(b"TU").is_err()) } else { None })
                .any(|m| m);
            if missing {
                f.problems.push("form fields without labels");
            }
        }
    }
    f
}

// ---------- sources ----------

fn scan_folder(dir: &Path) -> (Vec<Finding>, String, Vec<String>) {
    let mut files = vec![];
    walk(dir, &mut files);
    files.sort();
    let mut notes = vec![];
    if files.len() > MAX_PDFS {
        notes.push(format!("Only the first {MAX_PDFS} of {} PDFs were checked.", files.len()));
        files.truncate(MAX_PDFS);
    }
    let mut out = vec![];
    for p in files {
        let name = p.strip_prefix(dir).unwrap_or(&p).display().to_string();
        match std::fs::read(&p) {
            Ok(b) => out.push(analyze(&name, &b)),
            Err(e) => out.push(Finding { name, pages: 0, problems: vec![], unreadable: Some(e.to_string()) }),
        }
    }
    (out, format!("folder {}", dir.display()), notes)
}

fn walk(dir: &Path, out: &mut Vec<PathBuf>) {
    if let Ok(rd) = std::fs::read_dir(dir) {
        for e in rd.flatten() {
            let p = e.path();
            if p.is_dir() {
                walk(&p, out);
            } else if p.extension().map(|x| x.eq_ignore_ascii_case("pdf")).unwrap_or(false) {
                out.push(p);
            }
        }
    }
}

fn host_key(u: &url::Url) -> String {
    u.host_str().unwrap_or("").trim_start_matches("www.").to_lowercase()
}

fn disallowed(agent: &ureq::Agent, base: &url::Url) -> Vec<String> {
    let mut rules = vec![];
    if let Ok(r) = agent.get(base.join("/robots.txt").unwrap().as_str()).call() {
        if let Ok(t) = r.into_string() {
            let mut applies = false;
            for line in t.lines() {
                let l = line.split('#').next().unwrap_or("").trim();
                if let Some(v) = l.to_lowercase().strip_prefix("user-agent:") {
                    applies = v.trim() == "*";
                } else if applies {
                    if let Some(v) = l.strip_prefix("Disallow:").or_else(|| l.strip_prefix("disallow:")) {
                        let v = v.trim();
                        if !v.is_empty() {
                            rules.push(v.to_string());
                        }
                    }
                }
            }
        }
    }
    rules
}

fn hrefs(html: &str, base: &url::Url) -> Vec<url::Url> {
    let mut out = vec![];
    let lower = html.to_lowercase();
    let mut i = 0;
    while let Some(p) = lower[i..].find("href") {
        let s = i + p + 4;
        i = s;
        let rest = html[s..].trim_start();
        let rest = match rest.strip_prefix('=') { Some(r) => r.trim_start(), None => continue };
        let (q, body) = match rest.chars().next() {
            Some(c @ ('"' | '\'')) => (c, &rest[1..]),
            _ => continue,
        };
        if let Some(end) = body.find(q) {
            if let Ok(u) = base.join(body[..end].trim()) {
                out.push(u);
            }
        }
    }
    out
}

fn scan_site(start: &str) -> (Vec<Finding>, String, Vec<String>) {
    let base = match url::Url::parse(start) {
        Ok(u) => u,
        Err(e) => {
            eprintln!("Not a valid URL: {e}");
            std::process::exit(2);
        }
    };
    let agent = ureq::AgentBuilder::new().timeout(Duration::from_secs(25)).user_agent(UA).build();
    let rules = disallowed(&agent, &base);
    let blocked = |u: &url::Url| rules.iter().any(|r| u.path().starts_with(r.as_str()));
    let key = host_key(&base);
    let mut queue = VecDeque::from([base.clone()]);
    let mut seen: HashSet<String> = HashSet::new();
    seen.insert(base.as_str().to_string());
    let mut pdfs: Vec<url::Url> = vec![];
    let mut visited = 0;
    let mut notes = vec![];
    while let Some(u) = queue.pop_front() {
        if visited >= MAX_PAGES {
            notes.push(format!("Stopped crawling after {MAX_PAGES} pages, so some PDFs may not have been found."));
            break;
        }
        visited += 1;
        std::thread::sleep(Duration::from_millis(DELAY_MS));
        let resp = match agent.get(u.as_str()).call() {
            Ok(r) => r,
            Err(e) => {
                if visited == 1 {
                    let why = match &e {
                        ureq::Error::Status(c, _) => format!("the site answered with an error (HTTP {c}), which often means it blocks automated visitors"),
                        _ => "the site could not be reached".to_string(),
                    };
                    return (vec![], format!("{start} (could not be checked)"), vec![format!("The first page could not be fetched: {why}. Nothing was checked, so this says nothing about the site's PDFs. Try again later, or save the PDFs to a folder and run pdfcheck on the folder.")]);
                }
                continue;
            }
        };
        let ctype = resp.content_type().to_lowercase();
        if !ctype.contains("html") { continue; }
        let mut body = String::new();
        if resp.into_reader().take(3_000_000).read_to_string(&mut body).is_err() { continue; }
        for mut l in hrefs(&body, &u) {
            l.set_fragment(None);
            if host_key(&l) != key || !matches!(l.scheme(), "http" | "https") { continue; }
            if blocked(&l) { continue; }
            if !seen.insert(l.as_str().to_string()) { continue; }
            if l.path().to_lowercase().ends_with(".pdf") {
                pdfs.push(l);
            } else if l.query().is_none() || l.query().unwrap().len() < 30 {
                let p = l.path().to_lowercase();
                let skip = [".jpg", ".png", ".gif", ".zip", ".doc", ".docx", ".xls", ".xlsx", ".mp4", ".mp3", ".css", ".js", ".ics"];
                if !skip.iter().any(|s| p.ends_with(s)) { queue.push_back(l); }
            }
        }
    }
    if pdfs.len() > MAX_PDFS {
        notes.push(format!("Found {} PDFs, checked the first {MAX_PDFS}.", pdfs.len()));
        pdfs.truncate(MAX_PDFS);
    }
    let mut out = vec![];
    for u in pdfs {
        std::thread::sleep(Duration::from_millis(DELAY_MS));
        let name = u.as_str().to_string();
        match agent.get(u.as_str()).call() {
            Ok(r) => {
                let mut buf = vec![];
                if r.into_reader().take(MAX_PDF_BYTES + 1).read_to_end(&mut buf).is_err() || buf.len() as u64 > MAX_PDF_BYTES {
                    out.push(Finding { name, pages: 0, problems: vec![], unreadable: Some("download failed or over 30 MB".into()) });
                } else {
                    out.push(analyze(&name, &buf));
                }
            }
            Err(e) => out.push(Finding { name, pages: 0, problems: vec![], unreadable: Some(format!("download failed ({})", e.to_string().chars().take(40).collect::<String>())) }),
        }
    }
    if rules.iter().any(|r| r == "/") { notes.push("The site's robots.txt asks crawlers to stay out; nothing was fetched.".into()); }
    (out, format!("{} ({} pages crawled)", start, visited), notes)
}

// ---------- report ----------

fn stats(f: &[Finding]) -> (usize, usize, usize, usize) {
    let read: Vec<&Finding> = f.iter().filter(|x| x.unreadable.is_none()).collect();
    let clean = read.iter().filter(|x| x.problems.is_empty()).count();
    (f.len(), read.len(), clean, f.len() - read.len())
}

fn count(f: &[Finding], needle: &str) -> usize {
    f.iter().filter(|x| x.problems.iter().any(|p| p.starts_with(needle))).count()
}

fn lines(f: &[Finding], source: &str, notes: &[String]) -> Vec<(String, String)> {
    // (kind, text): kinds: h1,h2,p,li
    let (total, read, clean, unread) = stats(f);
    let mut v = vec![("h1".into(), "PDF accessibility structure report".into())];
    v.push(("p".into(), format!("Checked: {source}")));
    if total == 0 {
        if !source.contains("could not be checked") { v.push(("p".into(), "No PDFs were found.".into())); }
    } else {
        v.push(("p".into(), format!("{total} PDFs found. {read} could be read. {clean} of those passed every structural check. {} had at least one problem. {unread} could not be read by this tool and need checking by hand.", read - clean)));
        let mut hdr = false;
        let rows = [
            ("not tagged", "Not tagged (no structure for screen readers)"),
            ("no document language", "No document language"),
            ("no document title", "No document title"),
            ("title is set but", "Title set but not shown in title bar"),
            ("looks scanned", "Scanned pages with no text"),
            ("10+ pages", "Long files with no bookmarks"),
            ("form fields", "Form fields without labels"),
        ];
        for (k, label) in rows {
            let c = count(f, k);
            if c > 0 {
                if !hdr { v.push(("h2".into(), "Most common problems".into())); hdr = true; }
                v.push(("li".into(), format!("{label}: {c} of {read}")));
            }
        }
        let mut worst: Vec<&Finding> = f.iter().filter(|x| !x.problems.is_empty()).collect();
        worst.sort_by(|a, b| b.problems.len().cmp(&a.problems.len()).then(b.pages.cmp(&a.pages)));
        if !worst.is_empty() {
            v.push(("h2".into(), "Files to fix first (most problems, then most pages)".into()));
            for w in worst.iter().take(10) {
                v.push(("li".into(), format!("{} ({} pages): {}", w.name, w.pages, w.problems.join("; "))));
            }
            if worst.len() > 10 { v.push(("p".into(), format!("...and {} more.", worst.len() - 10))); }
        }
        let bad: Vec<&Finding> = f.iter().filter(|x| x.unreadable.is_some()).collect();
        if !bad.is_empty() {
            v.push(("h2".into(), "Could not be read (check by hand)".into()));
            for b in bad.iter().take(10) { v.push(("li".into(), format!("{}: {}", b.name, b.unreadable.as_deref().unwrap_or("")))); }
            if bad.len() > 10 { v.push(("p".into(), format!("...and {} more.", bad.len() - 10))); }
        }
    }
    for n in notes { v.push(("p".into(), n.clone())); }
    v.push(("h2".into(), "What this report can and cannot tell you".into()));
    v.push(("p".into(), "It checks structure only: whether a file is tagged, has a title and language, has a text layer, bookmarks and form labels. It does not check that headings are right, the reading order makes sense, images have good alt text, tables are marked up correctly, or colors have enough contrast. A file that passes here can still be inaccessible. Every important document needs a person to review it, ideally with a screen reader. This is not a legal or compliance finding.".into()));
    v
}

fn render_md(f: &[Finding], source: &str, notes: &[String]) -> String {
    let mut s = String::new();
    for (k, t) in lines(f, source, notes) {
        match k.as_str() {
            "h1" => s += &format!("# {t}\n\n"),
            "h2" => s += &format!("\n## {t}\n\n"),
            "li" => s += &format!("- {t}\n"),
            _ => s += &format!("{t}\n\n"),
        }
    }
    s
}

fn esc(t: &str) -> String {
    t.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

fn render_html(f: &[Finding], source: &str, notes: &[String]) -> String {
    let mut s = String::from("<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\"><title>PDF accessibility structure report</title><style>body{font:16px/1.5 system-ui,sans-serif;max-width:50rem;margin:2rem auto;padding:0 1rem}li{margin:.3rem 0;word-break:break-word}</style></head><body><main>\n");
    let mut in_ul = false;
    for (k, t) in lines(f, source, notes) {
        if k != "li" && in_ul { s += "</ul>\n"; in_ul = false; }
        match k.as_str() {
            "h1" => s += &format!("<h1>{}</h1>\n", esc(&t)),
            "h2" => s += &format!("<h2>{}</h2>\n", esc(&t)),
            "li" => { if !in_ul { s += "<ul>\n"; in_ul = true; } s += &format!("<li>{}</li>\n", esc(&t)); }
            _ => s += &format!("<p>{}</p>\n", esc(&t)),
        }
    }
    if in_ul { s += "</ul>\n"; }
    s + "</main></body></html>\n"
}
