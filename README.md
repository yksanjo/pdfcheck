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
- **Title.** A document title is set, and shown in the window title bar.
- **Text layer.** Pages have real text. Scanned pictures of pages do not.
- **Bookmarks.** Files with 10 or more pages have them.
- **Form labels.** Form fields have a label.

## What it cannot tell you

It does not check that the headings are the right headings, that the reading order makes sense, that images have useful alt text, that tables are marked up correctly, or that colors have enough contrast. A file can pass every check here and still be unusable with a screen reader, and a file that fails may be fine in practice. Treat the report as a list of places to look first, not as a verdict. Any important document needs a person to review it, ideally with a screen reader. This is not a legal or compliance finding.

Some files cannot be read by the tool (encrypted files, damaged files, very large files). The report lists them so you can check them by hand.

## How it treats websites

It reads the site's `robots.txt` and stays out of what it disallows, waits 0.3 seconds between requests, visits at most 60 pages on the same host, and checks at most 100 PDFs of up to 30 MB each. Only point it at sites you are allowed to check.

## Example

Run against a public federal accessibility site (60 pages crawled, 36 PDFs found):

```
# PDF accessibility structure report

Checked: https://www.section508.gov/ (60 pages crawled)

36 PDFs found. 34 could be read. 27 of those passed every structural check. 7 had at least one problem. 2 could not be read by this tool and need checking by hand.

## Most common problems

- Not tagged (no structure for screen readers): 1 of 34
- No document language: 3 of 34
- No document title: 4 of 34
- Title set but not shown in title bar: 3 of 34

## Files to fix first (most problems, then most pages)

- .../universal-design-business-case-infographic.pdf (1 pages): not tagged; no document language set; no document title
- .../copy-of-universal_design_-white-paper_vfinal.pdf (7 pages): no document language set; no document title
...
```

## About this project

I am not a programmer by background. I built this with AI coding tools and checked its results against `pdfinfo` and `qpdf` on sample files. It is version 0.1. Bug reports are welcome.

## License

Licensed under either of [MIT](LICENSE-MIT) or [Apache-2.0](LICENSE-APACHE), at your option.
