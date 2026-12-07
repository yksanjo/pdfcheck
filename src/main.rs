//! pdfcheck: point it at a website or a folder, get a one-page report on PDF accessibility structure.
//! It checks structure only. It cannot tell you a PDF is accessible. See the README.

use lopdf::{Document, Object};
use std::collections::{HashSet, VecDeque};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::Duration;

const MAX_PAGES: usize = 60;
const MAX_PDFS: usize = 100;
const MAX_PDF_BYTES: u64 = 150 * 1024 * 1024;
const MAX_PROBES: usize = 160;
static ALL: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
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
    if args.iter().any(|a| a == "--version" || a == "-V") {
        println!("pdfcheck {}", env!("CARGO_PKG_VERSION"));
        return;
    }
    let html = take_flag(&mut args, "--html");
    ALL.store(take_flag(&mut args, "--all"), std::sync::atomic::Ordering::Relaxed);
    let _md = take_flag(&mut args, "--md");
    if args.is_empty() || args.iter().any(|a| a == "-h" || a == "--help") {
        eprintln!("pdfcheck {}\n\nUsage: pdfcheck <website-url | folder> [--html] [--all]\n  --all  list every file with a problem, not just the first 10\n\nPrints a one-page report to the screen (markdown by default).\nExit code: 0 all PDFs passed, 1 problems found, 2 bad input, 3 the site could not be checked.\nSave it with:  pdfcheck https://example.org > report.md\nStructure checks only. It cannot confirm a PDF is accessible. See the README.", env!("CARGO_PKG_VERSION"));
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
    if source.contains("could not be checked") {
        std::process::exit(3);
    }
    if findings.iter().any(|f| !f.problems.is_empty()) {
        std::process::exit(1);
    }
}

fn take_flag(args: &mut Vec<String>, f: &str) -> bool {
    let n = args.len();
    args.retain(|a| a != f);
    n != args.len()
}

// ---------- analysis ----------

fn analyze(name: &str, bytes: &[u8]) -> Finding {
    let mut f = Finding { name: name.to_string(), pages: 0, problems: vec![], unreadable: None };
    let mut doc = match Document::load_mem(bytes) {
        Ok(d) => d,
        Err(e) => {
            f.unreadable = Some(format!("{e}").chars().take(80).collect());
            return f;
        }
    };
    if doc.is_encrypted() {
        // Many files are locked only against editing and open with an empty password.
        if doc.decrypt("").is_err() {
            f.unreadable = Some("needs a password, or uses encryption this tool cannot read".into());
            return f;
        }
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
    let title = best_title(&doc, catalog);
    match title {
        None => f.problems.push("no document title"),
        Some(t) => {
            if is_placeholder_title(&t) {
                f.problems.push("title is a placeholder or file name, not a real title");
            }
            let show = matches!(get(catalog, b"ViewerPreferences"), Some(Object::Dictionary(ref d)) if matches!(d.get(b"DisplayDocTitle"), Ok(Object::Boolean(true))));
            if !show {
                f.problems.push("title is set but not shown in the window title bar");
            }
        }
    }
    // text layer: scanned pages have no text operators (look inside reusable form blocks too)
    let mut with_text = 0;
    let mut checked = 0;
    for (_, id) in pages.iter().take(8) {
        checked += 1;
        if page_has_text(&doc, *id) {
            with_text += 1;
        }
    }
    if checked > 0 && with_text == 0 {
        f.problems.push("looks scanned (no text layer on the first pages, so a screen reader reads nothing)");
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

fn text_ops(bytes: &[u8]) -> bool {
    match lopdf::content::Content::decode(bytes) {
        Ok(c) => c.operations.iter().any(|o| matches!(o.operator.as_str(), "Tj" | "TJ" | "'" | "\"")),
        Err(_) => bytes.windows(2).any(|w| w == b"Tj" || w == b"TJ"),
    }
}

fn resolve<'a>(doc: &'a Document, o: &'a Object) -> Option<&'a Object> {
    match o {
        Object::Reference(id) => doc.get_object(*id).ok(),
        o => Some(o),
    }
}

fn forms_have_text(doc: &Document, res: &lopdf::Dictionary, depth: u32) -> bool {
    if depth > 3 {
        return false;
    }
    let xo = match res.get(b"XObject").ok().and_then(|o| resolve(doc, o)).and_then(|o| o.as_dict().ok()) {
        Some(d) => d,
        None => return false,
    };
    for (_, v) in xo.iter() {
        if let Some(Object::Stream(st)) = resolve(doc, v) {
            let is_form = matches!(st.dict.get(b"Subtype"), Ok(Object::Name(n)) if n == b"Form");
            if !is_form {
                continue;
            }
            let data = st.decompressed_content().unwrap_or_else(|_| st.content.clone());
            if text_ops(&data) {
                return true;
            }
            if let Some(r) = st.dict.get(b"Resources").ok().and_then(|o| resolve(doc, o)).and_then(|o| o.as_dict().ok()) {
                if forms_have_text(doc, r, depth + 1) {
                    return true;
                }
            }
        }
    }
    false
}

fn page_has_text(doc: &Document, id: lopdf::ObjectId) -> bool {
    let c = doc.get_page_content(id);
    if text_ops(&c) {
        return true;
    }
    if let Ok((res, refs)) = doc.get_page_resources(id) {
        if let Some(r) = res {
            if forms_have_text(doc, r, 0) {
                return true;
            }
        }
        for rid in refs {
            if let Ok(Object::Dictionary(r)) = doc.get_object(rid) {
                if forms_have_text(doc, r, 0) {
                    return true;
                }
            }
        }
    }
    false
}

fn pdf_string(b: &[u8]) -> String {
    if b.starts_with(&[0xFE, 0xFF]) {
        let u: Vec<u16> = b[2..].chunks(2).filter(|c| c.len() == 2).map(|c| u16::from_be_bytes([c[0], c[1]])).collect();
        String::from_utf16_lossy(&u)
    } else {
        String::from_utf8_lossy(b).to_string()
    }
}

fn xmp_title(xml: &str) -> Option<String> {
    let i = xml.find("<dc:title")?;
    let rest = &xml[i..];
    let li = rest.find("<rdf:li")?;
    let rest = &rest[li..];
    let gt = rest.find('>')?;
    if rest[..gt].ends_with('/') {
        return None; // empty title: <rdf:li .../>
    }
    let rest = &rest[gt + 1..];
    let end = rest.find("</rdf:li>")?;
    let t = rest[..end].trim();
    if t.is_empty() { None } else { Some(t.to_string()) }
}

fn best_title(doc: &Document, catalog: &lopdf::Dictionary) -> Option<String> {
    let info = doc
        .trailer
        .get(b"Info")
        .ok()
        .and_then(|i| resolve(doc, i))
        .and_then(|o| o.as_dict().ok())
        .and_then(|d| d.get(b"Title").ok())
        .and_then(|t| resolve(doc, t))
        .and_then(|t| if let Object::String(s, _) = t { Some(pdf_string(s)) } else { None })
        .map(|t| t.trim().to_string())
        .filter(|t| !t.is_empty());
    let xmp = catalog
        .get(b"Metadata")
        .ok()
        .and_then(|m| resolve(doc, m))
        .and_then(|o| if let Object::Stream(st) = o { st.decompressed_content().ok().or_else(|| Some(st.content.clone())) } else { None })
        .and_then(|b| xmp_title(&String::from_utf8_lossy(&b)));
    // A real title in either place counts; a placeholder only counts if there is nothing better.
    match (info, xmp) {
        (Some(a), Some(b)) => Some(if is_placeholder_title(&a) { b } else { a }),
        (Some(a), None) => Some(a),
        (None, Some(b)) => Some(b),
        (None, None) => None,
    }
}

fn is_placeholder_title(t: &str) -> bool {
    let l = t.trim().to_lowercase();
    let exts = [".doc", ".docx", ".ppt", ".pptx", ".xls", ".xlsx", ".pdf", ".indd", ".rtf", ".odt", ".tmp", ".wpd"];
    l.starts_with("microsoft word")
        || l.starts_with("microsoft powerpoint")
        || l.starts_with("microsoft excel")
        || l.starts_with("untitled")
        || l.starts_with("document1")
        || l.starts_with("scan")  && l.len() < 14
        || exts.iter().any(|e| l.ends_with(e))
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
    // ASCII-only lowercasing keeps byte positions identical to the original text.
    let lower = html.to_ascii_lowercase();
    for attr in ["href", "src", "data"] {
        let mut i = 0;
        while let Some(p) = lower[i..].find(attr) {
            let s = i + p + attr.len();
            i = s;
            let rest = html[s..].trim_start();
            let rest = match rest.strip_prefix('=') { Some(r) => r.trim_start(), None => continue };
            let (q, body) = match rest.chars().next() {
                Some(c @ ('"' | '\'')) => (c, &rest[1..]),
                _ => continue,
            };
            if let Some(end) = body.find(q) {
                let raw = body[..end].trim().replace("&amp;", "&");
                if let Ok(u) = base.join(&raw) {
                    out.push(u);
                }
            }
        }
    }
    out
}

/// Links that are usually documents even though the address does not end in .pdf
/// (CivicPlus DocumentCenter, Granicus, Legistar, WordPress downloads, and similar).
fn looks_like_document(u: &url::Url) -> bool {
    let p = u.path().to_lowercase();
    if p.ends_with(".pdf") {
        return true;
    }
    let other = [".doc", ".docx", ".xls", ".xlsx", ".ppt", ".pptx", ".zip", ".jpg", ".jpeg", ".png", ".gif", ".mp4", ".mp3", ".csv", ".txt", ".html", ".htm", ".svg", ".webp", ".ics", ".css", ".js"];
    if other.iter().any(|e| p.ends_with(e)) {
        return false;
    }
    let hints = [
        "/documentcenter/view", "/documentcenter/home/view", "/agendacenter/viewfile", "/archivecenter/viewfile",
        "/showdocument", "/showpublisheddocument", "viewfile", "/download", "/getattachment", "/filestorage",
        "/media/", "/files/", "/file/", "/metaviewer", "/attachments/", "/documents/", "/document/", "/doc/",
    ];
    hints.iter().any(|h| p.contains(h)) || u.query().map(|q| q.to_lowercase().contains("pdf")).unwrap_or(false)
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
    let mut cands: Vec<(url::Url, bool)> = vec![]; // (link, address ends in .pdf)
    let mut other_hosts: std::collections::BTreeMap<String, usize> = Default::default();
    let mut visited = 0;
    let mut notes = vec![];
    if rules.iter().any(|r| r == "/") {
        return (vec![], format!("{start} (could not be checked)"), vec!["The site's robots.txt asks automated visitors to stay out, so nothing was fetched.".into()]);
    }
    while let Some(u) = queue.pop_front() {
        if visited >= MAX_PAGES {
            notes.push(format!("Stopped crawling after {MAX_PAGES} pages, so some PDFs may not have been found."));
            break;
        }
        visited += 1;
        eprintln!("crawling page {visited}: {}", u.path());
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
        let mut raw = vec![];
        if resp.into_reader().take(3_000_000).read_to_end(&mut raw).is_err() { continue; }
        let body = String::from_utf8_lossy(&raw).to_string();
        for mut l in hrefs(&body, &u) {
            l.set_fragment(None);
            if !matches!(l.scheme(), "http" | "https") { continue; }
            if host_key(&l) != key {
                if looks_like_document(&l) && seen.insert(l.as_str().to_string()) {
                    *other_hosts.entry(host_key(&l)).or_insert(0) += 1;
                }
                continue;
            }
            if blocked(&l) { continue; }
            if !seen.insert(l.as_str().to_string()) { continue; }
            let is_pdf = l.path().to_lowercase().ends_with(".pdf");
            if is_pdf {
                cands.push((l, true));
            } else if looks_like_document(&l) {
                cands.push((l, false));
            } else if l.query().is_none() || l.query().unwrap().len() < 30 {
                let p = l.path().to_lowercase();
                let skip = [".jpg", ".jpeg", ".png", ".gif", ".zip", ".doc", ".docx", ".xls", ".xlsx", ".ppt", ".pptx", ".mp4", ".mp3", ".css", ".js", ".ics", ".svg", ".webp"];
                if !skip.iter().any(|s| p.ends_with(s)) { queue.push_back(l); }
            }
        }
    }
    if cands.len() > MAX_PROBES {
        notes.push(format!("Found {} document links, looked at the first {MAX_PROBES}.", cands.len()));
        cands.truncate(MAX_PROBES);
    }
    let dl = ureq::AgentBuilder::new().timeout(Duration::from_secs(120)).user_agent(UA).build();
    let mut out = vec![];
    let mut not_pdf = 0;
    for (u, is_pdf) in cands {
        if out.len() >= MAX_PDFS {
            notes.push(format!("Checked the first {MAX_PDFS} PDFs; there are more."));
            break;
        }
        std::thread::sleep(Duration::from_millis(DELAY_MS));
        eprintln!("checking {} ({} PDFs so far)", u.path(), out.len());
        let name = u.as_str().to_string();
        match dl.get(u.as_str()).call() {
            Ok(r) => {
                let mut buf = vec![];
                let ok = r.into_reader().take(MAX_PDF_BYTES + 1).read_to_end(&mut buf).is_ok();
                let big = buf.len() as u64 > MAX_PDF_BYTES;
                let head = &buf[..buf.len().min(1024)];
                let looks_pdf = head.windows(4).any(|w| w == b"%PDF");
                if big && looks_pdf {
                    out.push(Finding { name, pages: 0, problems: vec![], unreadable: Some(format!("over {} MB, too large to check", MAX_PDF_BYTES / 1024 / 1024)) });
                } else if !looks_pdf {
                    if is_pdf { out.push(Finding { name, pages: 0, problems: vec![], unreadable: Some(if ok { "the link did not return a PDF".into() } else { "download was cut off or timed out".into() }) }); } else { not_pdf += 1; }
                } else if !ok {
                    out.push(Finding { name, pages: 0, problems: vec![], unreadable: Some("download was cut off or timed out".into()) });
                } else {
                    out.push(analyze(&name, &buf));
                }
            }
            Err(e) => {
                if is_pdf { out.push(Finding { name, pages: 0, problems: vec![], unreadable: Some(match &e { ureq::Error::Status(c, _) => format!("the link returned HTTP {c}"), _ => "download failed".to_string() }) }); }
            }
        }
    }
    let _ = not_pdf;
    if !other_hosts.is_empty() {
        let n: usize = other_hosts.values().sum();
        let list: Vec<String> = other_hosts.iter().take(6).map(|(h, c)| format!("{h} ({c})")).collect();
        notes.push(format!("{n} document links point to other web addresses and were NOT checked: {}. Run pdfcheck on those addresses too, or download the files into a folder.", list.join(", ")));
    }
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
            ("title is a placeholder", "Title is a placeholder or file name"),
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
        let cap = if ALL.load(std::sync::atomic::Ordering::Relaxed) { usize::MAX } else { 10 };
        let mut worst: Vec<&Finding> = f.iter().filter(|x| !x.problems.is_empty()).collect();
        worst.sort_by(|a, b| b.problems.len().cmp(&a.problems.len()).then(b.pages.cmp(&a.pages)));
        if !worst.is_empty() {
            v.push(("h2".into(), "Files to fix first (most problems, then most pages)".into()));
            for w in worst.iter().take(cap) {
                v.push(("li".into(), format!("{} ({} pages): {}", w.name, w.pages, w.problems.join("; "))));
            }
            if worst.len() > cap { v.push(("p".into(), format!("...and {} more (use --all to list them).", worst.len() - cap))); }
        }
        let bad: Vec<&Finding> = f.iter().filter(|x| x.unreadable.is_some()).collect();
        if !bad.is_empty() {
            v.push(("h2".into(), "Could not be read (check by hand)".into()));
            for b in bad.iter().take(cap) { v.push(("li".into(), format!("{}: {}", b.name, b.unreadable.as_deref().unwrap_or("")))); }
            if bad.len() > cap { v.push(("p".into(), format!("...and {} more.", bad.len() - cap))); }
        }
    }
    for n in notes { v.push(("p".into(), n.clone())); }
    v.push(("h2".into(), "What this report can and cannot tell you".into()));
    v.push(("p".into(), "It checks structure only: whether a file is tagged, has a real title and a language, has a text layer, bookmarks and form labels. Files it cannot download or read are listed separately and are not counted as passing. It does not check that headings are right, the reading order makes sense, images have good alt text, tables are marked up correctly, or colors have enough contrast. A file that passes here can still be inaccessible. Every important document needs a person to review it, ideally with a screen reader. This is not a legal or compliance finding.".into()));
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

#[cfg(test)]
mod tests {
    use super::*;
    use lopdf::{dictionary, Stream};

    /// Build a one-page PDF. `page_content` is the page's content stream; `form` is the
    /// content of an optional reusable form block drawn by the page.
    fn make_pdf(page_content: &str, form: Option<&str>, title: Option<&str>) -> Vec<u8> {
        let mut doc = Document::with_version("1.5");
        let pages_id = doc.new_object_id();
        let mut resources = dictionary! {};
        if let Some(f) = form {
            let form_id = doc.add_object(Stream::new(
                dictionary! { "Type" => "XObject", "Subtype" => "Form", "BBox" => vec![0.into(), 0.into(), 100.into(), 100.into()] },
                f.as_bytes().to_vec(),
            ));
            resources.set("XObject", dictionary! { "Fm0" => form_id });
        }
        let content_id = doc.add_object(Stream::new(dictionary! {}, page_content.as_bytes().to_vec()));
        let page_id = doc.add_object(dictionary! {
            "Type" => "Page", "Parent" => pages_id, "Contents" => content_id,
            "MediaBox" => vec![0.into(), 0.into(), 200.into(), 200.into()], "Resources" => resources,
        });
        doc.objects.insert(pages_id, Object::Dictionary(dictionary! { "Type" => "Pages", "Kids" => vec![page_id.into()], "Count" => 1 }));
        let cat = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages_id });
        doc.trailer.set("Root", cat);
        if let Some(t) = title {
            let info = doc.add_object(dictionary! { "Title" => Object::string_literal(t) });
            doc.trailer.set("Info", info);
        }
        let mut out = vec![];
        doc.save_to(&mut out).unwrap();
        out
    }

    fn has(f: &Finding, needle: &str) -> bool {
        f.problems.iter().any(|p| p.contains(needle))
    }

    #[test]
    fn plain_text_pdf_is_not_called_scanned() {
        for content in ["BT /F1 12 Tf (Hello) Tj ET", "BT /F1 12 Tf (Hello)Tj ET", "BT\n[(Hel) -20 (lo)]TJ\nET", "BT (a) ' ET"] {
            let f = analyze("t.pdf", &make_pdf(content, None, Some("A real title")));
            assert!(f.unreadable.is_none());
            assert!(!has(&f, "scanned"), "falsely scanned: {content}");
        }
    }

    #[test]
    fn text_inside_a_form_block_is_found() {
        let f = analyze("t.pdf", &make_pdf("q /Fm0 Do Q", Some("BT /F1 12 Tf (Hi) Tj ET"), None));
        assert!(!has(&f, "scanned"));
    }

    #[test]
    fn picture_only_page_is_called_scanned() {
        let f = analyze("t.pdf", &make_pdf("q 200 0 0 200 0 0 cm /Im0 Do Q", None, None));
        assert!(has(&f, "scanned"));
    }

    #[test]
    fn missing_and_placeholder_titles() {
        assert!(has(&analyze("t.pdf", &make_pdf("BT (x) Tj ET", None, None)), "no document title"));
        assert!(has(&analyze("t.pdf", &make_pdf("BT (x) Tj ET", None, Some("Microsoft Word - Document1.docx"))), "placeholder"));
        assert!(!has(&analyze("t.pdf", &make_pdf("BT (x) Tj ET", None, Some("Board agenda, March 2026"))), "placeholder"));
    }

    #[test]
    fn xmp_title_is_read() {
        let x = r#"<x:xmpmeta><dc:title><rdf:Alt><rdf:li xml:lang="x-default">Budget 2026</rdf:li></rdf:Alt></dc:title></x:xmpmeta>"#;
        assert_eq!(xmp_title(x).as_deref(), Some("Budget 2026"));
        assert_eq!(xmp_title("<x/>"), None);
        let empty = r#"<dc:title><rdf:Alt><rdf:li xml:lang="x-default"/></rdf:Alt></dc:title><dc:description><rdf:Alt><rdf:li>Not a title</rdf:li></rdf:Alt></dc:description>"#;
        assert_eq!(xmp_title(empty), None);
    }

    #[test]
    fn garbage_is_reported_not_a_crash() {
        let f = analyze("t.pdf", b"this is not a pdf");
        assert!(f.unreadable.is_some());
    }

    #[test]
    fn link_finder_survives_non_ascii_text() {
        let base = url::Url::parse("https://example.org/a/").unwrap();
        let html = "<p>İstanbul İİİ</p><a href=\"/files/x.pdf\">x</a><a HREF='b.pdf'>b</a><a href=\"/DocumentCenter/View/123/Agenda\">c</a>";
        let l: Vec<String> = hrefs(html, &base).iter().map(|u| u.to_string()).collect();
        assert!(l.contains(&"https://example.org/files/x.pdf".to_string()));
        assert!(l.contains(&"https://example.org/a/b.pdf".to_string()));
        assert!(l.contains(&"https://example.org/DocumentCenter/View/123/Agenda".to_string()));
    }

    #[test]
    fn document_center_links_count_as_documents() {
        let u = |s: &str| url::Url::parse(s).unwrap();
        assert!(looks_like_document(&u("https://city.gov/DocumentCenter/View/123/Budget")));
        assert!(looks_like_document(&u("https://city.gov/AgendaCenter/ViewFile/Agenda/_01012026-55")));
        assert!(looks_like_document(&u("https://city.gov/a/b.PDF")));
        assert!(!looks_like_document(&u("https://city.gov/about-us")));
        assert!(!looks_like_document(&u("https://city.gov/files/guide.docx")));
    }

    #[test]
    fn placeholder_title_rules() {
        assert!(is_placeholder_title("Microsoft PowerPoint - Deck"));
        assert!(is_placeholder_title("Sept Mtg Docs - signed.pdf"));
        assert!(!is_placeholder_title("Annual Report"));
    }
}
