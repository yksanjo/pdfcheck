# pdfcheck

Point it at a website or a folder. Get a one-page, plain-English report on how the PDFs are built for people who use screen readers.

```sh
pdfcheck https://example.org            # crawl a site, check every PDF it links to
pdfcheck ./documents                    # check every PDF in a folder
pdfcheck https://example.org --html > report.html
```

No config, no accounts, one small binary. The report prints to the screen as markdown. Add `--html` for a web page.

## Install

Download the file for your system (macOS or Linux, Intel or ARM) from the [Releases page](https://github.com/yksanjo/pdfcheck/releases), unpack it, and put `pdfcheck` on your `PATH`. Linux binaries need glibc 2.35 or newer.

Or, with Rust installed: `cargo install --git https://github.com/yksanjo/pdfcheck`

## What it checks (structure only)

For each PDF:

- **Tagged.** Has a tag tree, which is what gives screen readers headings, lists and reading order.
- **Language.** A document language is set.
- **Title.** A document title is set (Info or XMP), is not a placeholder or a file name, and is shown in the window title bar.
- **Text layer.** The first 8 pages draw real text. Pages that are only pictures are reported as scanned.
- **Bookmarks.** Files with 10 or more pages have them.
- **Form labels.** Form fields have a label.

Language and bookmarks are checks the 0.1.0 version did not make.

## What it cannot tell you

It does not check that the headings are the right headings, that the reading order makes sense, that images have useful alt text, that tables are marked up correctly, or that colors have enough contrast. A file can pass every check here and still be unusable with a screen reader, and a file that fails may be fine in practice. Treat the report as a list of places to look first, not as a verdict. Any important document needs a person to review it, ideally with a screen reader. This is not a legal or compliance finding.

Some files cannot be read by the tool (files that need a password or use encryption it cannot read, damaged files, files over 150 MB). The report lists them so you can check them by hand. Files locked only with an owner password are opened and checked.

## How it treats websites

It reads the site's `robots.txt` and stays out of what it disallows, waits 0.3 seconds between requests, visits at most 60 pages on the same host, and checks at most 100 PDFs of up to 150 MB each (120 second download limit). Links that do not end in `.pdf` but look like document downloads (for example `DocumentCenter/View/...`) are tested by reading the first bytes; at most 160 such tests are made. Links to other web addresses are not followed. The report counts them and names the hosts, so you can run the tool on those separately. Only point it at sites you are allowed to check. If a site blocks the tool, the report says it could not be checked.

## Options and exit codes

- `--html` prints a web page instead of markdown.
- `--all` lists every file with a problem, not just the worst ones.
- `--version` prints the version.

Exit code 0: every PDF read passed. 1: problems found, or files could not be read. 2: bad input. 3: the site or folder could not be checked.

## Example

Run against a public federal accessibility site:

```
# PDF accessibility structure report

Checked: https://www.section508.gov/ (60 pages crawled)

36 PDFs found. 36 could be read. 28 of those passed every structural check. 8 had at least one problem. 0 could not be read by this tool and need checking by hand.


## Most common problems

- Not tagged (no structure for screen readers): 1 of 36
- No document language: 4 of 36
- No document title: 4 of 36
- Title set but not shown in title bar: 4 of 36

## Files to fix first (most problems, then most pages)

- https://www.section508.gov/~assets/files/universal-design-business-case-infographic.pdf (1 pages): not tagged (no heading, list or reading-order str
- https://www.section508.gov/~assets/files/copy-of-universal_design_-white-paper_vfinal.pdf (7 pages): no document language set; no document title
- https://www.section508.gov/~assets/files/va508directive6221_12_2008.pdf (7 pages): no document language set; title is set but not shown in the windo
...
```

Results depend on what the site links to on the day you run it.

## Tests

`cargo test` runs unit tests for the link finder, title check and document-link detection. The report logic was also compared file by file with `pdfinfo` and `pdftotext` on a folder of 57 public PDFs.

## About this project

I am not a programmer by background. I built this with AI coding tools and checked its results against `pdfinfo`, `pdftotext` and `qpdf` on sample files. It is early software. Bug reports are welcome.

## License

Licensed under either of [MIT](LICENSE-MIT) or [Apache-2.0](LICENSE-APACHE), at your option.
