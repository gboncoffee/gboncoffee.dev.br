//! gabs2: Gabriel's Blog System 2.
//!
//! Builds the site from Org files into `public/`, replacing the old Emacs
//! `org-publish` setup. Run it from the site root (or pass the site root as the
//! first argument).

use std::cmp::min;
use std::collections::HashMap;
use std::error::Error;
use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};

use orgize::ast::{Headline, Link, Paragraph};
use orgize::export::{Container, Event, HtmlEscape, HtmlExport, TraversalContext, Traverser};
use orgize::rowan::ast::AstNode;
use orgize::{Org, SyntaxKind, SyntaxNode};

type Result<T> = std::result::Result<T, Box<dyn Error>>;

/// A directory of Org files. Sections with a sitemap title get an `index.html`
/// listing their pages, newest first.
struct Section {
    dir: &'static str,
    sitemap_title: Option<&'static str>,
}

const SECTIONS: &[Section] = &[
    Section {
        dir: "",
        sitemap_title: None,
    },
    Section {
        dir: "literature",
        sitemap_title: Some("My literary work"),
    },
    Section {
        dir: "posts",
        sitemap_title: Some("Thoughts on computing, philosophy, games, etc"),
    },
    // No index: the sidebar lists the projects (see `projects_nav`).
    Section {
        dir: "projects",
        sitemap_title: None,
    },
];

const MONTHS: [&str; 12] = [
    "January",
    "February",
    "March",
    "April",
    "May",
    "June",
    "July",
    "August",
    "September",
    "October",
    "November",
    "December",
];

/// The parts of the page around the content.
struct Templates {
    head: String,
    header: String,
    footer: String,
}

impl Templates {
    /// The header has a `{{projects}}` for the list of projects in the sidebar,
    /// filled here, and a `{{date}}` for the page's date, filled per page.
    fn load(root: &Path) -> Result<Templates> {
        let header = fs::read_to_string(root.join("header.html"))?;
        Ok(Templates {
            head: fs::read_to_string(root.join("head.html"))?,
            header: header.replace("{{projects}}", &projects_nav(&root.join("projects"))?),
            footer: fs::read_to_string(root.join("footer.html"))?,
        })
    }

    fn header(&self, date: &str) -> String {
        self.header.replace("{{date}}", date)
    }

    fn page(&self, lang: &str, title_plain: &str, date: &str, content: &str) -> String {
        format!(
            "<!DOCTYPE html>\n\
             <html lang=\"{lang}\">\n\
             <head>\n\
             {head}\
             <title>{title}</title>\n\
             </head>\n\
             <body>\n\
             <div id=\"preamble\" class=\"status\">\n\
             {header}\
             </div>\n\
             <div id=\"content\" class=\"content\">\n\
             {content}\
             </div>\n\
             <div id=\"postamble\" class=\"status\">\n\
             {footer}\
             </div>\n\
             </body>\n\
             </html>\n",
            lang = HtmlEscape(lang),
            head = self.head,
            title = HtmlEscape(title_plain),
            header = self.header(date),
            footer = self.footer,
        )
    }
}

/// A timestamp from `#+DATE`, enough to sort and print it.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct Date {
    year: u32,
    month: u32,
    day: u32,
    hour: u32,
    minute: u32,
    second: u32,
}

impl Date {
    /// Parses things like `<2026-11-30 Mon 09:11>` or `<2025-06-22 19:43:21>`.
    fn parse(s: &str) -> Option<Date> {
        let s = s.trim().trim_start_matches(['<', '[']);
        let mut parts = s.split_whitespace();

        let mut ymd = parts.next()?.split('-').map(|n| n.parse::<u32>().ok());
        let (year, month, day) = (ymd.next()??, ymd.next()??, ymd.next()??);
        if !(1..=12).contains(&month) {
            return None;
        }

        let (mut hour, mut minute, mut second) = (0, 0, 0);
        if let Some(time) = parts
            .map(|p| p.trim_end_matches(['>', ']']))
            .find(|p| p.contains(':'))
        {
            let mut hms = time.split(':').map(|n| n.parse::<u32>().ok());
            hour = hms.next()??;
            minute = hms.next()??;
            second = hms.next().flatten().unwrap_or(0);
        }

        Some(Date {
            year,
            month,
            day,
            hour,
            minute,
            second,
        })
    }

    fn html(&self) -> String {
        format!(
            "{:02} {}, {} <i>Anno Domini</i> - {:02}:{:02}",
            self.day,
            MONTHS[self.month as usize - 1],
            self.year,
            self.hour,
            self.minute
        )
    }
}

/// An exported Org page.
struct Page {
    stem: String,
    title_html: String,
    date: Option<Date>,
}

/// Wraps orgize's HTML exporter to match what the site expects from Emacs'
/// exporter: verse lines, figures, footnotes, links between Org files, special
/// strings, etc.
#[derive(Default)]
struct Exporter {
    html: HtmlExport,
    /// Rendering a title or footnote: no paragraphs around the text.
    inline: bool,
    /// Inside ~code~ or =verbatim=, where special strings stay as they are.
    in_code: usize,
    /// Level of the topmost headlines, which become <h2>.
    min_level: usize,
    headlines: Vec<(usize, String, String)>,
    figures: usize,
    /// Footnote labels, in the order they were first referenced.
    footnote_refs: Vec<String>,
    footnote_defs: HashMap<String, String>,
}

impl Exporter {
    fn push(&mut self, s: impl AsRef<str>) {
        self.html.push_str(s);
    }

    fn footnote_number(&mut self, label: &str) -> usize {
        match self.footnote_refs.iter().position(|l| l == label) {
            Some(i) => i + 1,
            None => {
                self.footnote_refs.push(label.to_string());
                self.footnote_refs.len()
            }
        }
    }

    /// A paragraph holding only an image becomes a figure, like in Emacs.
    fn figure(&mut self, paragraph: &Paragraph) -> bool {
        let mut links = paragraph.syntax().children().filter_map(Link::cast);
        let (Some(link), None) = (links.next(), links.next()) else {
            return false;
        };
        let only_link = paragraph.syntax().children_with_tokens().all(|e| {
            matches!(e.kind(), SyntaxKind::LINK | SyntaxKind::AFFILIATED_KEYWORD)
                || e.to_string().trim().is_empty()
        });
        if !only_link || !link.is_image() {
            return false;
        }

        let path = link.path();
        let path = path.trim_start_matches("file:");
        self.push(format!(
            "<div class=\"figure\">\n<p>{}\n</p>\n",
            image(path)
        ));
        if let Some(caption) = link.caption().and_then(|c| c.value()) {
            self.figures += 1;
            let caption = render_inline(caption.trim());
            self.push(format!(
                "<p><span class=\"figure-number\">Figure {}: </span>{}</p>\n",
                self.figures, caption
            ));
        }
        self.push("</div>\n");
        true
    }

    fn footnotes(&self) -> String {
        if self.footnote_refs.is_empty() {
            return String::new();
        }
        let mut out = String::from(
            "<div id=\"footnotes\">\n<h2 class=\"footnotes\">Footnotes: </h2>\n<div id=\"text-footnotes\">\n",
        );
        for (i, label) in self.footnote_refs.iter().enumerate() {
            let n = i + 1;
            let def = self.footnote_defs.get(label).map(String::as_str).unwrap_or("");
            let _ = write!(
                out,
                "\n<div class=\"footdef\"><sup><a id=\"fn.{n}\" class=\"footnum\" href=\"#fnr.{n}\" role=\"doc-backlink\">{n}</a></sup> \
                 <div class=\"footpara\" role=\"doc-footnote\"><p class=\"footpara\">\n{def}\n</p></div></div>\n"
            );
        }
        out += "\n\n</div>\n</div>\n";
        out
    }
}

impl Traverser for Exporter {
    fn event(&mut self, event: Event, ctx: &mut TraversalContext) {
        match event {
            // Emacs wraps nothing in <main> or <section>.
            Event::Enter(Container::Document(_)) | Event::Leave(Container::Document(_)) => {}
            Event::Enter(Container::Section(_)) | Event::Leave(Container::Section(_)) => {}

            Event::Enter(Container::Paragraph(p)) => {
                if p.syntax().to_string().trim().is_empty() {
                    // Blank lines after a headline. Skipping also skips Leave.
                    ctx.skip();
                } else if self.inline || first_in_item(&p) {
                } else if self.figure(&p) {
                    ctx.skip();
                } else {
                    self.push("<p>\n");
                }
            }
            Event::Leave(Container::Paragraph(p)) => {
                if !self.inline && !first_in_item(&p) {
                    self.push("\n</p>\n");
                }
            }

            // The page title is the <h1>, so headlines start at <h2>.
            Event::Enter(Container::Headline(headline)) => {
                let level = headline.level();
                let relative = level + 1 - self.min_level.clamp(1, level);
                let h = min(relative + 1, 6);
                let id = format!("sec-{}", self.headlines.len() + 1);
                let mut title = Exporter {
                    inline: true,
                    ..Default::default()
                };
                let mut title_ctx = TraversalContext::default();
                for elem in headline.title() {
                    title.element(elem, &mut title_ctx);
                }
                let title = title.html.finish();
                self.push(format!("<h{h} id=\"{id}\">{title}</h{h}>\n"));
                self.headlines.push((relative, id, title));
            }
            Event::Leave(Container::Headline(_)) => {}

            // orgize doesn't parse markup inside verse blocks, so each line is
            // rendered on its own, keeping its indentation.
            Event::Enter(Container::VerseBlock(block)) => {
                let mut out = String::from("<p class=\"verse\">\n");
                for line in block_content(block.syntax()).lines() {
                    let text = line.trim_start();
                    out += &"&#xa0;".repeat(line.len() - text.len());
                    out += &render_inline(text);
                    out += "<br />\n";
                }
                out += "</p>\n";
                self.push(out);
                ctx.skip();
            }

            Event::Enter(Container::QuoteBlock(_)) => self.push("<blockquote>\n"),
            Event::Leave(Container::QuoteBlock(_)) => self.push("</blockquote>\n"),

            Event::Enter(Container::Code(_)) | Event::Enter(Container::Verbatim(_)) => {
                self.in_code += 1;
                self.push("<code>");
            }
            Event::Leave(Container::Code(_)) | Event::Leave(Container::Verbatim(_)) => {
                self.in_code -= 1;
                self.push("</code>");
            }
            Event::Text(text) => {
                let text = HtmlEscape(&*text).to_string();
                if self.in_code > 0 {
                    self.push(text);
                } else {
                    self.push(special_strings(&text));
                }
            }

            Event::Enter(Container::SourceBlock(block)) => {
                let class = match block.language() {
                    Some(lang) => format!("src src-{}", lang.trim()),
                    None => "src".to_string(),
                };
                self.push(format!(
                    "<pre class=\"{}\"><code>{}</code></pre>\n",
                    HtmlEscape(class),
                    HtmlEscape(unescape_block(&block.value()))
                ));
                ctx.skip();
            }
            Event::Enter(Container::ExampleBlock(block)) => {
                let content = unescape_block(&block_content(block.syntax()));
                self.push(format!("<pre class=\"example\">\n{}</pre>\n", HtmlEscape(content)));
                ctx.skip();
            }

            Event::Enter(Container::Link(link)) => {
                let path = link.path();
                if link.is_image() {
                    self.push(image(path.trim_start_matches("file:")));
                    ctx.skip();
                } else {
                    self.push(format!("<a href=\"{}\">", HtmlEscape(link_target(&path))));
                    if !link.has_description() {
                        self.push(format!("{}</a>", HtmlEscape(path.trim_start_matches("file:"))));
                        ctx.skip();
                    }
                }
            }
            Event::Leave(Container::Link(_)) => self.push("</a>"),

            Event::Enter(Container::FnRef(fn_ref)) => {
                let n = self.footnote_number(&footnote_label(&fn_ref.syntax().to_string()));
                self.push(format!(
                    "<sup><a id=\"fnr.{n}\" class=\"footref\" href=\"#fn.{n}\" role=\"doc-backlink\">{n}</a></sup>"
                ));
                ctx.skip();
            }
            // orgize keeps the definition's text unparsed, so it's rendered here.
            Event::Enter(Container::FnDef(fn_def)) => {
                let raw = fn_def.syntax().to_string();
                let label = footnote_label(&raw);
                let content = raw.trim_start().split_once(']').map(|(_, c)| c).unwrap_or("");
                self.footnote_defs.insert(label, render_inline(content.trim()));
                ctx.skip();
            }

            Event::Enter(Container::AffiliatedKeyword(_)) | Event::Enter(Container::Keyword(_)) => {
                ctx.skip()
            }

            Event::LineBreak(_) => self.push("<br />\n"),

            event => self.html.event(event, ctx),
        }
    }
}

fn image(path: &str) -> String {
    let alt = path.rsplit('/').next().unwrap_or(path);
    format!("<img src=\"{}\" alt=\"{}\" />", HtmlEscape(path), HtmlEscape(alt))
}

/// The raw text inside a block.
fn block_content(node: &SyntaxNode) -> String {
    node.children_with_tokens()
        .find(|e| e.kind() == SyntaxKind::BLOCK_CONTENT)
        .map(|e| e.to_string())
        .unwrap_or_default()
}

/// Emacs doesn't wrap the first paragraph of a list item in <p>.
fn first_in_item(paragraph: &Paragraph) -> bool {
    let Some(parent) = paragraph.syntax().parent() else {
        return false;
    };
    parent.kind() == SyntaxKind::LIST_ITEM_CONTENT
        && parent.children().find(|c| c.kind() == SyntaxKind::PARAGRAPH).as_ref() == Some(paragraph.syntax())
}

/// Label of a footnote reference or definition, from `[fn:LABEL...`.
fn footnote_label(raw: &str) -> String {
    raw.trim_start()
        .trim_start_matches("[fn:")
        .split([']', ':'])
        .next()
        .unwrap_or("")
        .to_string()
}

/// Rewrites links to other Org files so they point to the exported pages.
fn link_target(path: &str) -> String {
    let path = path.strip_prefix("file:").unwrap_or(path);
    if path.contains("://") {
        return path.to_string();
    }
    let (file, anchor) = match path.split_once("::") {
        Some((f, a)) => (f, Some(a)),
        None => (path, None),
    };
    let mut target = match file.strip_suffix(".org") {
        Some(stem) => format!("{stem}.html"),
        None => file.to_string(),
    };
    if let Some(anchor) = anchor {
        target += "#";
        target += anchor.trim_start_matches('#');
    }
    target
}

/// Removes the commas Org uses to escape `*` and `#+` at the start of lines
/// inside blocks.
fn unescape_block(content: &str) -> String {
    content
        .split_inclusive('\n')
        .map(|line| {
            let text = line.trim_start();
            let indent = &line[..line.len() - text.len()];
            match text.strip_prefix(',') {
                Some(rest) if rest.starts_with('*') || rest.starts_with("#+") || rest.starts_with(',') => {
                    format!("{indent}{rest}")
                }
                _ => line.to_string(),
            }
        })
        .collect()
}

/// Org's special strings, which Emacs exports as typographic characters.
fn special_strings(text: &str) -> String {
    text.replace("\\-", "&#x00ad;")
        .replace("---", "&#x2014;")
        .replace("--", "&#x2013;")
        .replace("...", "&#x2026;")
}

/// Renders a bit of Org markup with no paragraph around it.
fn render_inline(org: &str) -> String {
    let mut exporter = Exporter {
        inline: true,
        ..Default::default()
    };
    Org::parse(org).traverse(&mut exporter);
    exporter.html.finish().trim().to_string()
}

/// Renders a bit of Org markup as plain text, e.g. for <title>.
fn render_plain(org: &str) -> String {
    struct Plain(String);
    impl Traverser for Plain {
        fn event(&mut self, event: Event, _: &mut TraversalContext) {
            if let Event::Text(text) = event {
                self.0 += &text;
            }
        }
    }
    let mut plain = Plain(String::new());
    Org::parse(org).traverse(&mut plain);
    plain.0.trim().to_string()
}

/// How deep the table of contents goes, from `#+OPTIONS: toc:N`.
fn toc_depth(options: &str) -> usize {
    for opt in options.split_whitespace() {
        if let Some(v) = opt.strip_prefix("toc:") {
            return match v {
                "t" => 6,
                "nil" => 0,
                n => n.parse().unwrap_or(0),
            };
        }
    }
    0
}

fn toc(headlines: &[(usize, String, String)], depth: usize) -> String {
    if depth == 0 || headlines.is_empty() {
        return String::new();
    }
    let mut out = String::from(
        "<div id=\"table-of-contents\" role=\"doc-toc\">\n<h2>Table of Contents</h2>\n\
         <div id=\"text-table-of-contents\" role=\"doc-toc\">\n<ul>\n",
    );
    for (level, id, title) in headlines.iter().filter(|(l, _, _)| *l <= depth) {
        let indent = "  ".repeat(level - 1);
        let _ = writeln!(out, "{indent}<li><a href=\"#{id}\">{title}</a></li>");
    }
    out += "</ul>\n</div>\n</div>\n";
    out
}

/// The document's keywords (`#+TITLE`, `#+DATE`...), by uppercase key. The
/// first one wins.
fn keywords(org: &Org) -> HashMap<String, String> {
    let mut keywords: HashMap<String, String> = HashMap::new();
    for kw in org.document().keywords() {
        keywords
            .entry(kw.key().to_ascii_uppercase())
            .or_insert_with(|| kw.value().trim().to_string());
    }
    keywords
}

fn org_files(dir: &Path) -> Result<Vec<PathBuf>> {
    let mut files: Vec<PathBuf> = fs::read_dir(dir)?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.is_file() && p.extension().is_some_and(|e| e == "org"))
        .collect();
    files.sort();
    Ok(files)
}

/// The sidebar's list of projects, newest first. Each is named by the start of
/// its title, e.g. "Barigui" for "Barigui - Mouse oriented window manager".
fn projects_nav(dir: &Path) -> Result<String> {
    let mut projects = Vec::new();
    for src in org_files(dir)? {
        let text = fs::read_to_string(&src)?;
        let keywords = keywords(&Org::parse(&text));
        let stem = src.file_stem().unwrap().to_string_lossy().into_owned();
        let title = render_plain(keywords.get("TITLE").unwrap_or(&stem));
        let name = title
            .split(" - ")
            .next()
            .and_then(|t| t.split(" (").next())
            .unwrap_or(&title)
            .trim()
            .to_string();
        let date = keywords.get("DATE").and_then(|d| Date::parse(d));
        projects.push((date, stem, name));
    }
    projects.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));

    let mut out = String::new();
    for (_, stem, name) in projects {
        let _ = writeln!(
            out,
            "<li><a href=\"/projects/{}.html\">{}</a></li>",
            HtmlEscape(&stem),
            HtmlEscape(&name)
        );
    }
    Ok(out)
}

fn export_file(src: &Path, dest: &Path, templates: &Templates) -> Result<Page> {
    let text = fs::read_to_string(src)?;
    let org = Org::parse(&text);
    let keywords = keywords(&org);

    let stem = src.file_stem().unwrap().to_string_lossy().into_owned();
    let title = keywords.get("TITLE").cloned().unwrap_or_else(|| stem.clone());
    let lang = keywords.get("LANGUAGE").map(String::as_str).unwrap_or("en");
    let date = keywords.get("DATE").and_then(|d| Date::parse(d));
    let depth = keywords.get("OPTIONS").map(|o| toc_depth(o)).unwrap_or(0);

    let mut exporter = Exporter {
        min_level: org
            .document()
            .syntax()
            .descendants()
            .filter_map(Headline::cast)
            .map(|h| h.level())
            .min()
            .unwrap_or(1),
        ..Default::default()
    };
    org.traverse(&mut exporter);
    let footnotes = exporter.footnotes();
    let toc = toc(&exporter.headlines, depth);

    let title_html = render_inline(&title);
    let body = exporter.html.finish();
    let content = format!("<h1 class=\"title\">{title_html}</h1>\n{toc}{body}{footnotes}");
    let date_html = date.map(|d| d.html()).unwrap_or_default();
    let html = templates.page(lang, &render_plain(&title), &date_html, &content);
    fs::write(dest, html)?;

    Ok(Page {
        stem,
        title_html,
        date,
    })
}

fn sitemap(title: &str, mut pages: Vec<Page>, dest: &Path, templates: &Templates) -> Result<()> {
    // Newest first; pages with the same date by name, so the order is stable.
    pages.sort_by(|a, b| b.date.cmp(&a.date).then_with(|| a.stem.cmp(&b.stem)));

    let mut content = format!("<h1 class=\"title\">{}</h1>\n<ul class=\"org-ul\">\n", HtmlEscape(title));
    for page in &pages {
        let date = page.date.map(|d| d.html()).unwrap_or_default();
        let _ = writeln!(
            content,
            "<li><h2><a href=\"{}.html\">{}</a></h2><p> {}</p></li>",
            HtmlEscape(&page.stem),
            page.title_html,
            date
        );
    }
    content += "</ul>\n";

    fs::write(dest, templates.page("en", title, "", &content))?;
    Ok(())
}

fn copy_dir(src: &Path, dest: &Path) -> Result<()> {
    fs::create_dir_all(dest)?;
    for entry in fs::read_dir(src)? {
        let entry = entry?;
        let to = dest.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            copy_dir(&entry.path(), &to)?;
        } else {
            fs::copy(entry.path(), to)?;
        }
    }
    Ok(())
}

fn build(root: &Path) -> Result<()> {
    let templates = Templates::load(root)?;
    let public = root.join("public");

    // Always build from scratch, so pages whose source was removed don't
    // linger (and get deleted from the server by deploy.sh's rsync --delete).
    if public.exists() {
        fs::remove_dir_all(&public)?;
    }

    for section in SECTIONS {
        let src_dir = root.join(section.dir);
        let dest_dir = public.join(section.dir);
        fs::create_dir_all(&dest_dir)?;

        let mut pages = Vec::new();
        for src in org_files(&src_dir)? {
            let dest = dest_dir.join(src.with_extension("html").file_name().unwrap());
            let page = export_file(&src, &dest, &templates)
                .map_err(|e| format!("{}: {e}", src.display()))?;
            pages.push(page);
        }

        if let Some(title) = section.sitemap_title {
            sitemap(title, pages, &dest_dir.join("index.html"), &templates)?;
        }
    }

    copy_dir(&root.join("static"), &public.join("static"))?;
    Ok(())
}

fn main() {
    let root = std::env::args().nth(1).unwrap_or_else(|| ".".to_string());
    if let Err(e) = build(Path::new(&root)) {
        eprintln!("gabs2: {e}");
        std::process::exit(1);
    }
    println!("Build complete!");
}
