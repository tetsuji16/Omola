//! Documentation layer: renders `Documentation(info=...)` HTML of the active class.

use super::widgets::paint_icon;
use crate::app::{DocView, Loadable, OmolaApp};
use crate::html::{Block, ImageRef, Inline, Style};
use crate::library::{resolve_link, LinkTarget};
use crate::theme;
use egui::{Color32, FontFamily, RichText, Sense, Stroke, Vec2};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

const BODY: f32 = 12.5;

/// Rendering context shared by all blocks of one page.
struct Ctx<'a> {
    class: &'a str,
    roots: &'a BTreeMap<String, PathBuf>,
    find: String,
    clicked: Option<String>,
}

impl OmolaApp {
    pub fn documentation_layer(&mut self, ui: &mut egui::Ui, class: &str) {
        if self.find_open {
            ui.horizontal(|ui| {
                ui.add_space(6.0);
                ui.label("Find:");
                let r =
                    ui.add(egui::TextEdit::singleline(&mut self.find_query).desired_width(220.0));
                if !r.has_focus() && self.find_query.is_empty() {
                    r.request_focus();
                }
                if ui.small_button("x").clicked() {
                    self.find_open = false;
                    self.find_query.clear();
                }
            });
            ui.separator();
        }
        let page = match self.docs.get(class) {
            None => {
                self.request_doc(class);
                return loading(ui);
            }
            Some(Loadable::Loading) => return loading(ui),
            Some(Loadable::Failed(e)) => {
                ui.add_space(8.0);
                ui.label(
                    RichText::new(format!("  Documentation is not available: {e}"))
                        .color(theme::TEXT_WEAK),
                );
                return;
            }
            Some(Loadable::Ready(page)) => page,
        };
        let comment = if page.doc.comment.is_empty() {
            class.to_owned()
        } else {
            page.doc.comment.clone()
        };
        let mut ctx = Ctx {
            class,
            roots: &page.doc.roots,
            find: if self.find_open {
                self.find_query.to_lowercase()
            } else {
                String::new()
            },
            clicked: None,
        };
        let children = if page.doc.restriction == "package" {
            self.children_of(class)
        } else {
            Vec::new()
        };
        let view = self.doc_view;
        egui::ScrollArea::vertical()
            .id_salt(("doc", class))
            .auto_shrink([false, false])
            .show(ui, |ui| {
                egui::Frame::new()
                    .inner_margin(egui::Margin {
                        left: 8,
                        right: 12,
                        top: 8,
                        bottom: 12,
                    })
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.spacing_mut().item_spacing.y = 4.0;
                        match view {
                            DocView::Formatted => {
                                ui.label(RichText::new(comment).family(theme::bold()).size(BODY));
                                ui.add_space(4.0);
                                ui.label(
                                    RichText::new("Information")
                                        .family(theme::bold())
                                        .size(13.5)
                                        .color(theme::DOC_GREEN),
                                );
                                ui.add_space(2.0);
                                if page.info.is_empty() {
                                    ui.label(
                                        RichText::new("(no information)").color(theme::TEXT_WEAK),
                                    );
                                }
                                blocks(ui, &page.info, &mut ctx);
                                if !children.is_empty() {
                                    ui.add_space(10.0);
                                    ui.label(
                                        RichText::new("Package Content")
                                            .family(theme::bold())
                                            .size(13.5)
                                            .color(theme::DOC_GREEN),
                                    );
                                    ui.add_space(2.0);
                                    package_content(ui, &children, &mut ctx);
                                }
                            }
                            DocView::InfoSource => source_text(ui, &page.doc.info_html),
                            DocView::RevisionSource => source_text(ui, &page.doc.revisions_html),
                        }
                    });
            });
        if let Some(href) = ctx.clicked.take() {
            self.follow_link(class, &href);
        }
    }

    fn follow_link(&mut self, class: &str, href: &str) {
        // Explicit file URIs are already serialized for the OS. The historical
        // resolver's File path retains their literal spelling for image lookup;
        // serializing that spelling again would double-escape '%' and turn a
        // UNC authority into a relative local path.
        let href = href.trim();
        if href.starts_with("file://") {
            self.open_url(href);
            return;
        }
        let roots = match self.docs.get(class) {
            Some(Loadable::Ready(p)) => p.doc.roots.clone(),
            _ => BTreeMap::new(),
        };
        match resolve_link(href, class, &roots) {
            LinkTarget::Class(target) => self.open_class(&target),
            LinkTarget::External(url) => self.open_url(&url),
            LinkTarget::File(path) => match file_uri(&path) {
                Ok(uri) => self.open_url(&uri),
                Err(error) => self.error(
                    crate::backend::LogTab::Syntax,
                    format!("Cannot open documentation file: {error}"),
                ),
            },
            LinkTarget::Unsupported(link) => self.error(
                crate::backend::LogTab::Syntax,
                format!("Unsupported documentation link: {link}"),
            ),
        }
    }

    fn open_url(&mut self, url: &str) {
        // Opened by the operating system; nothing is fetched by Omola itself.
        self.pending_url = Some(url.to_owned());
    }
}

fn loading(ui: &mut egui::Ui) {
    ui.add_space(10.0);
    ui.horizontal(|ui| {
        ui.add_space(8.0);
        ui.spinner();
        ui.label("Loading documentation from OMC...");
    });
}

fn source_text(ui: &mut egui::Ui, text: &str) {
    let mut t = text;
    ui.add(
        egui::TextEdit::multiline(&mut t)
            .code_editor()
            .frame(egui::Frame::NONE)
            .desired_width(f32::INFINITY),
    );
}

fn blocks(ui: &mut egui::Ui, list: &[Block], ctx: &mut Ctx<'_>) {
    for block in list {
        block_ui(ui, block, ctx);
    }
}

fn block_ui(ui: &mut egui::Ui, block: &Block, ctx: &mut Ctx<'_>) {
    match block {
        Block::Paragraph(inlines) => {
            paragraph(ui, inlines, BODY, false, ctx);
            ui.add_space(5.0);
        }
        Block::Heading(level, inlines) => {
            let size = match level {
                1 => 20.0,
                2 => 17.0,
                3 => 15.0,
                4 => 13.5,
                _ => BODY,
            };
            ui.add_space(4.0);
            paragraph(ui, inlines, size, true, ctx);
            ui.add_space(4.0);
        }
        Block::List { ordered, items } => {
            for (i, item) in items.iter().enumerate() {
                ui.horizontal_top(|ui| {
                    ui.add_space(18.0);
                    let marker = if *ordered {
                        format!("{}.", i + 1)
                    } else {
                        "\u{2022}".into()
                    };
                    ui.add_sized(
                        Vec2::new(14.0, 16.0),
                        egui::Label::new(RichText::new(marker).size(BODY)),
                    );
                    ui.vertical(|ui| {
                        ui.spacing_mut().item_spacing.y = 2.0;
                        for b in item {
                            match b {
                                Block::Paragraph(inl) => paragraph(ui, inl, BODY, false, ctx),
                                other => block_ui(ui, other, ctx),
                            }
                        }
                    });
                });
            }
            ui.add_space(5.0);
        }
        Block::Table(rows) => {
            egui::Frame::new()
                .stroke(Stroke::new(1.0, Color32::from_rgb(0xC0, 0xC0, 0xC0)))
                .inner_margin(2.0)
                .show(ui, |ui| {
                    egui::Grid::new(ui.next_auto_id())
                        .striped(false)
                        .spacing(Vec2::new(10.0, 4.0))
                        .show(ui, |ui| {
                            for row in rows {
                                for cell in row {
                                    ui.vertical(|ui| {
                                        for b in &cell.blocks {
                                            match b {
                                                Block::Paragraph(inl) => {
                                                    paragraph(ui, inl, BODY, cell.header, ctx)
                                                }
                                                other => block_ui(ui, other, ctx),
                                            }
                                        }
                                    });
                                }
                                ui.end_row();
                            }
                        });
                });
            ui.add_space(5.0);
        }
        Block::Preformatted { text, link } => {
            egui::Frame::new()
                .fill(Color32::from_rgb(0xF6, 0xF6, 0xF6))
                .inner_margin(6.0)
                .show(ui, |ui| {
                    let mut rich = RichText::new(text).monospace().size(12.0);
                    let mut sense = Sense::hover();
                    if link.is_some() {
                        rich = rich.color(theme::LINK).underline();
                        sense = Sense::click();
                    }
                    let response = ui.add(egui::Label::new(rich).sense(sense));
                    anchor_response(response, link.as_deref(), ctx);
                });
            ui.add_space(5.0);
        }
        Block::Rule => {
            ui.separator();
        }
        Block::Quote(inner) => {
            ui.horizontal_top(|ui| {
                ui.add_space(24.0);
                ui.vertical(|ui| blocks(ui, inner, ctx));
            });
        }
    }
}

fn family(style: &Style, force_bold: bool) -> FontFamily {
    let bold = style.bold || force_bold;
    if style.code {
        FontFamily::Monospace
    } else if bold && style.italic {
        theme::bold_italic()
    } else if bold {
        theme::bold()
    } else if style.italic {
        theme::italic()
    } else {
        FontFamily::Proportional
    }
}

fn paragraph(ui: &mut egui::Ui, inlines: &[Inline], size: f32, bold: bool, ctx: &mut Ctx<'_>) {
    // Images that stand alone in a paragraph are laid out as blocks.
    if inlines.iter().all(|i| matches!(i, Inline::Image(_))) {
        for inline in inlines {
            if let Inline::Image(img) = inline {
                image(ui, img, ctx);
            }
        }
        return;
    }
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = Vec2::new(0.0, 2.0);
        for inline in inlines {
            match inline {
                Inline::Text { text, style, link } => {
                    let size = if style.sup || style.sub {
                        size * 0.75
                    } else {
                        size
                    };
                    for (piece, hit) in split_find(text, &ctx.find) {
                        let mut rich = RichText::new(piece).family(family(style, bold)).size(size);
                        if style.underline || link.is_some() {
                            rich = rich.underline();
                        }
                        if link.is_some() {
                            rich = rich.color(theme::LINK);
                        }
                        if hit {
                            rich = rich.background_color(Color32::from_rgb(0xFF, 0xE0, 0x66));
                        }
                        match link {
                            Some(href) => {
                                let response = ui.add(egui::Label::new(rich).sense(Sense::click()));
                                anchor_response(response, Some(href), ctx);
                            }
                            None => {
                                ui.add(egui::Label::new(rich));
                            }
                        }
                    }
                }
                Inline::LineBreak => ui.end_row(),
                Inline::Image(img) => image(ui, img, ctx),
            }
        }
    });
}

/// Split text into (piece, matches_find_query) runs, case-insensitively.
pub fn split_find<'t>(text: &'t str, query: &str) -> Vec<(&'t str, bool)> {
    if query.is_empty() {
        return vec![(text, false)];
    }
    let lower = text.to_lowercase();
    if lower.len() != text.len() {
        // Lower-casing changed byte lengths; fall back to a whole-run match.
        return vec![(text, lower.contains(query))];
    }
    let mut out = Vec::new();
    let mut last = 0;
    let mut from = 0;
    while let Some(pos) = lower[from..].find(query) {
        let start = from + pos;
        let end = start + query.len();
        if !text.is_char_boundary(start) || !text.is_char_boundary(end) {
            break;
        }
        if start > last {
            out.push((&text[last..start], false));
        }
        out.push((&text[start..end], true));
        last = end;
        from = end;
    }
    if last < text.len() {
        out.push((&text[last..], false));
    }
    out
}

/// All formatted anchor content uses this one click endpoint. The image URI
/// is never used as the destination of an enclosing anchor.
fn anchor_response(response: egui::Response, href: Option<&str>, ctx: &mut Ctx<'_>) {
    if let Some(href) = href {
        let response = response
            .on_hover_cursor(egui::CursorIcon::PointingHand)
            .on_hover_text(href);
        if response.clicked() {
            ctx.clicked = Some(href.to_owned());
        }
    }
}

fn image_placeholder(ui: &mut egui::Ui, img: &ImageRef, ctx: &mut Ctx<'_>, error: Option<String>) {
    let text = if img.alt.is_empty() {
        &img.src
    } else {
        &img.alt
    };
    let mut rich = RichText::new(format!("[image: {text}]"))
        .color(theme::TEXT_WEAK)
        .size(11.0);
    let mut sense = Sense::hover();
    if img.link.is_some() {
        rich = rich.color(theme::LINK).underline();
        sense = Sense::click();
    }
    let mut response = ui.add(egui::Label::new(rich).sense(sense));
    if let Some(error) = error {
        response = response.on_hover_text(error);
    }
    anchor_response(response, img.link.as_deref(), ctx);
}

fn image(ui: &mut egui::Ui, img: &ImageRef, ctx: &mut Ctx<'_>) {
    match resolve_link(&img.src, ctx.class, ctx.roots) {
        LinkTarget::File(path) if path.is_file() => {
            let uri = match image_source_uri(ui.ctx(), &path) {
                Ok(uri) => uri,
                Err(error) => {
                    image_placeholder(ui, img, ctx, Some(error.to_string()));
                    return;
                }
            };
            let mut image = egui::Image::new(&uri).fit_to_original_size(1.0);
            let max_w = ui.available_width().max(40.0);
            image = match (img.width, img.height) {
                (Some(w), Some(h)) => image.fit_to_exact_size(Vec2::new(w.min(max_w), h)),
                (Some(w), None) => image.max_width(w.min(max_w)),
                (None, Some(h)) => image.max_height(h).max_width(max_w),
                (None, None) => image.max_width(max_w),
            };
            if img.link.is_some() {
                image = image.sense(Sense::click());
            }
            match ui
                .ctx()
                .try_load_image(&uri, egui::load::SizeHint::Width(1024))
            {
                Ok(_) => {
                    let response = ui.add(image);
                    anchor_response(response, img.link.as_deref(), ctx);
                }
                Err(error) => image_placeholder(ui, img, ctx, Some(error.to_string())),
            }
        }
        _ => image_placeholder(ui, img, ctx, None),
    }
}

/// Serialize an absolute local path as a file URI. Keep the authority in UNC
/// paths, retain the drive letter, and encode UTF-8 path bytes exactly once.
fn file_uri(path: &Path) -> std::io::Result<String> {
    let invalid = || {
        std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "documentation file path is not a representable absolute file URI",
        )
    };
    let raw = path.to_str().ok_or_else(invalid)?;
    if let Some(uri) = absolute_file_uri(raw) {
        return Ok(uri);
    }
    let absolute = std::path::absolute(path)?;
    absolute_file_uri(absolute.to_str().ok_or_else(invalid)?).ok_or_else(invalid)
}

fn absolute_file_uri(raw: &str) -> Option<String> {
    let windows_drive = |s: &str| {
        let bytes = s.as_bytes();
        bytes.len() >= 3
            && bytes[0].is_ascii_alphabetic()
            && bytes[1] == b':'
            && matches!(bytes[2], b'/' | b'\\')
    };
    let normalized = if let Some(unc) = raw.strip_prefix(r"\\?\UNC\") {
        format!("//{}", unc.replace('\\', "/"))
    } else if let Some(drive) = raw.strip_prefix(r"\\?\") {
        if !windows_drive(drive) {
            return None;
        }
        drive.replace('\\', "/")
    } else if windows_drive(raw) || raw.starts_with(r"\\") {
        raw.replace('\\', "/")
    } else {
        raw.to_owned()
    };
    if let Some(unc) = normalized.strip_prefix("//") {
        let (host, path) = unc.split_once('/')?;
        if host.is_empty() || path.is_empty() {
            return None;
        }
        Some(format!(
            "file://{}/{}",
            escape_uri(host, false),
            escape_uri(path, true)
        ))
    } else if windows_drive(&normalized) {
        Some(format!("file:///{}", escape_uri(&normalized, true)))
    } else if normalized.starts_with('/') {
        Some(format!("file://{}", escape_uri(&normalized, true)))
    } else {
        None
    }
}

fn escape_uri(value: &str, path: bool) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut result = String::with_capacity(value.len());
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric()
            || matches!(byte, b'-' | b'.' | b'_' | b'~')
            || (path && matches!(byte, b'/' | b':'))
        {
            result.push(byte as char);
        } else {
            result.push('%');
            result.push(HEX[(byte >> 4) as usize] as char);
            result.push(HEX[(byte & 15) as usize] as char);
        }
    }
    result
}

/// egui_extras' file loader tries the literal URI spelling before its
/// percent-decoded form. That can display a different file when both spellings
/// exist. For escaped paths cache bytes read from the resolved filesystem path
/// under a distinct URI; unescaped paths still use the ordinary async loader.
fn image_source_uri(ctx: &egui::Context, path: &Path) -> std::io::Result<String> {
    use std::io::Read;
    let uri = file_uri(path)?;
    let requires_exact_read = uri.contains('%')
        || (!cfg!(windows) && !uri.starts_with("file:///"))
        || path.to_string_lossy().starts_with(r"\\?\");
    if !requires_exact_read {
        return Ok(uri);
    }
    let key = format!("bytes://omola-documentation/{uri}");
    if ctx.try_load_bytes(&key).is_ok() {
        return Ok(key);
    }
    // Bound each compressed file's synchronous read for the exact-path fallback.
    // This is not a global cache/decoded-pixel limit or a refresh guarantee;
    // egui still owns the image cache. Ordinary async images are unchanged.
    const MAX_EXACT_IMAGE_BYTES: u64 = 32 * 1024 * 1024;
    let too_large = || {
        std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "documentation image exceeds the 32 MiB exact-path loading limit",
        )
    };
    let file = std::fs::File::open(path)?;
    let len = file.metadata()?.len();
    if len > MAX_EXACT_IMAGE_BYTES {
        return Err(too_large());
    }
    let mut bytes = Vec::with_capacity(len as usize);
    file.take(MAX_EXACT_IMAGE_BYTES + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_EXACT_IMAGE_BYTES {
        return Err(too_large());
    }
    ctx.include_bytes(key.clone(), bytes);
    Ok(key)
}

fn package_content(ui: &mut egui::Ui, children: &[(String, String, String)], ctx: &mut Ctx<'_>) {
    egui::Frame::new()
        .stroke(Stroke::new(1.0, Color32::from_rgb(0xC0, 0xC0, 0xC0)))
        .show(ui, |ui| {
            egui::Grid::new(("package_content", ctx.class))
                .striped(true)
                .spacing(Vec2::new(12.0, 3.0))
                .show(ui, |ui| {
                    ui.label(RichText::new("Name").family(theme::bold()).size(BODY));
                    ui.label(
                        RichText::new("Description")
                            .family(theme::bold())
                            .size(BODY),
                    );
                    ui.end_row();
                    for (name, restriction, comment) in children {
                        ui.horizontal(|ui| {
                            let (r, _) = ui.allocate_exact_size(Vec2::splat(16.0), Sense::hover());
                            let icon = if restriction == "package" {
                                egui_material_icons::icons::ICON_INVENTORY_2
                            } else {
                                egui_material_icons::icons::ICON_WIDGETS
                            };
                            paint_icon(ui, r.center(), icon, 13.0, theme::TEXT_WEAK);
                            let short = crate::library::short_name(name);
                            let link = ui
                                .add(
                                    egui::Label::new(
                                        RichText::new(short)
                                            .size(BODY)
                                            .color(theme::LINK)
                                            .underline(),
                                    )
                                    .sense(Sense::click()),
                                )
                                .on_hover_cursor(egui::CursorIcon::PointingHand);
                            if link.clicked() {
                                ctx.clicked = Some(format!("modelica://{name}"));
                            }
                        });
                        ui.label(RichText::new(comment).size(BODY));
                        ui.end_row();
                    }
                });
        });
}

#[cfg(test)]
mod tests {
    use super::{absolute_file_uri, file_uri, image_source_uri, split_find};
    use std::path::Path;

    #[test]
    fn file_uri_formats_unix_and_windows_paths() {
        assert_eq!(
            file_uri(Path::new("/tmp/a b/x.png")).unwrap(),
            "file:///tmp/a%20b/x.png"
        );
        assert_eq!(
            file_uri(Path::new(r"C:\Users\a b\x.png")).unwrap(),
            "file:///C:/Users/a%20b/x.png"
        );
    }

    #[test]
    fn file_uri_encodes_reserved_and_unicode_names_and_windows_authority() {
        for (path, expected) in [
            (
                "/tmp/測定 データ%20#?.png",
                "file:///tmp/%E6%B8%AC%E5%AE%9A%20%E3%83%87%E3%83%BC%E3%82%BF%2520%23%3F.png",
            ),
            (
                r"C:\Users\測定 データ%20#name.png",
                "file:///C:/Users/%E6%B8%AC%E5%AE%9A%20%E3%83%87%E3%83%BC%E3%82%BF%2520%23name.png",
            ),
            (
                r"\\server\Share Name\x#y.png",
                "file://server/Share%20Name/x%23y.png",
            ),
            (
                r"\\?\UNC\server\Share Name\x#y.png",
                "file://server/Share%20Name/x%23y.png",
            ),
            (r"\\?\C:\folder\x%20.png", "file:///C:/folder/x%2520.png"),
        ] {
            assert_eq!(absolute_file_uri(path).as_deref(), Some(expected), "{path}");
        }
        assert!(file_uri(Path::new("relative.png"))
            .unwrap()
            .starts_with("file:///"));
    }

    #[test]
    fn explicit_file_and_external_links_keep_original_uri_at_open_boundary() {
        let fixture = crate::library::modelica_uri_regression::Fixture::new();
        let mut app = crate::app::OmolaApp::with_worker(crate::backend::Worker::spawn(
            fixture.0.join("worker"),
            || {},
        ));
        for href in [
            "file:///tmp/a%20b.png",
            "file://server/share/a%20b.png",
            "https://example.test/a%20b#section",
            "mailto:a@example.test",
        ] {
            app.follow_link("Demo.Example", href);
            assert_eq!(app.pending_url.take().as_deref(), Some(href), "{href}");
        }
    }

    #[test]
    fn resolved_resource_link_and_image_bytes_are_not_reinterpreted() {
        use crate::app::{DocPage, Loadable, OmolaApp};
        use crate::backend::Worker;
        use crate::library::{resolve_link, ClassDoc, LinkTarget};
        use std::{collections::BTreeMap, fs};

        let fixture = crate::library::modelica_uri_regression::Fixture::new();
        let root = fixture.0.join("Demo");
        fs::create_dir_all(&root).unwrap();
        let target = root.join("literal%20#name.png");
        let rival = root.join("literal%2520%23name.png");
        image::RgbaImage::from_pixel(1, 2, image::Rgba([255, 0, 0, 255]))
            .save(&target)
            .unwrap();
        image::RgbaImage::from_pixel(3, 4, image::Rgba([0, 255, 0, 255]))
            .save(&rival)
            .unwrap();
        let roots = BTreeMap::from([("Demo".into(), root.clone())]);
        let href = "modelica:/Demo/literal%2520%23name.png";
        assert_eq!(
            resolve_link(href, "Demo.Example", &roots),
            LinkTarget::File(target.clone())
        );
        let mut app = OmolaApp::with_worker(Worker::spawn(fixture.0.join("worker"), || {}));
        app.docs.insert(
            "Demo.Example".into(),
            Loadable::Ready(DocPage {
                doc: ClassDoc {
                    class: "Demo.Example".into(),
                    roots: roots.clone(),
                    ..Default::default()
                },
                info: vec![],
            }),
        );
        app.follow_link("Demo.Example", href);
        let link = app.pending_url.take().unwrap();
        assert!(link.ends_with("/literal%2520%23name.png"), "{link}");
        assert_eq!(link, file_uri(&target).unwrap());

        let ctx = egui::Context::default();
        egui_extras::install_image_loaders(&ctx);
        let key = image_source_uri(&ctx, &target).unwrap();
        assert!(key.starts_with("bytes://omola-documentation/"));
        let egui::load::BytesPoll::Ready { bytes, .. } = ctx.try_load_bytes(&key).unwrap() else {
            panic!("exact resource bytes must already be available")
        };
        assert_eq!(&*bytes, fs::read(&target).unwrap().as_slice());
        let rival_key = image_source_uri(&ctx, &rival).unwrap();
        assert_ne!(key, rival_key);
        let egui::load::BytesPoll::Ready { bytes, .. } = ctx.try_load_bytes(&rival_key).unwrap()
        else {
            panic!("rival resource bytes must already be available")
        };
        assert_eq!(&*bytes, fs::read(&rival).unwrap().as_slice());
        assert_eq!(image_source_uri(&ctx, &target).unwrap(), key);
        // Verify the actual egui image loader decodes both distinct files,
        // not merely that a URI string was produced or that a path exists.
        for (uri, expected_size) in [(&key, [1, 2]), (&rival_key, [3, 4])] {
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
            loop {
                match ctx
                    .try_load_image(uri, egui::load::SizeHint::Width(1024))
                    .unwrap()
                {
                    egui::load::ImagePoll::Ready { image } => {
                        assert_eq!(image.size, expected_size);
                        break;
                    }
                    egui::load::ImagePoll::Pending { .. } => {
                        assert!(
                            std::time::Instant::now() < deadline,
                            "image decode timed out"
                        );
                        std::thread::sleep(std::time::Duration::from_millis(10));
                    }
                }
            }
        }
        let explicit = format!("file://{}", target.display());
        let LinkTarget::File(explicit_path) = resolve_link(&explicit, "Demo.Example", &roots)
        else {
            panic!("existing explicit file image lookup must remain available")
        };
        assert_eq!(explicit_path, target);
        assert_eq!(image_source_uri(&ctx, &explicit_path).unwrap(), key);

        #[cfg(unix)]
        {
            let query = root.join("a?b.png");
            fs::write(&query, b"query name").unwrap();
            let href = "modelica:/Demo/a%3Fb.png";
            app.follow_link("Demo.Example", href);
            assert!(app.pending_url.take().unwrap().ends_with("/a%3Fb.png"));
            assert_eq!(
                resolve_link(href, "Demo.Example", &roots),
                LinkTarget::File(query.clone())
            );
            let key = image_source_uri(&ctx, &query).unwrap();
            let egui::load::BytesPoll::Ready { bytes, .. } = ctx.try_load_bytes(&key).unwrap()
            else {
                panic!("query resource bytes")
            };
            assert_eq!(&*bytes, b"query name");
        }
        let oversized = root.join("oversized image.png");
        let file = fs::File::create(&oversized).unwrap();
        file.set_len(32 * 1024 * 1024 + 1).unwrap();
        assert!(image_source_uri(&ctx, &oversized)
            .unwrap_err()
            .to_string()
            .contains("32 MiB"));
    }

    #[test]
    fn find_splits_case_insensitively() {
        assert_eq!(
            split_find("The Modelica library", "modelica"),
            vec![("The ", false), ("Modelica", true), (" library", false)]
        );
        assert_eq!(split_find("abc", ""), vec![("abc", false)]);
        assert_eq!(
            split_find("aXa", "a"),
            vec![("a", true), ("X", false), ("a", true)]
        );
    }
}

#[cfg(test)]
mod linked_image_route_tests {
    use super::*;
    use egui::{Event, Modifiers, PointerButton, Pos2, RawInput, Rect};
    #[test]
    fn documentation_linked_image_click_uses_the_authored_anchor() {
        let fixture = crate::library::modelica_uri_regression::Fixture::new();
        let root = fixture.0.join("Demo");
        std::fs::create_dir_all(root.join("Resources")).unwrap();
        let path = root.join("Resources/figure.png");
        ::image::RgbaImage::from_pixel(80, 60, ::image::Rgba([80, 160, 80, 255]))
            .save(&path)
            .unwrap();
        let roots = BTreeMap::from([("Demo".into(), root)]);
        let href = "modelica://Demo.Next";
        let img = r#"<img src="modelica://Demo/Resources/figure.png" alt="Figure" width="80" height="60">"#;
        let mut results = Vec::new();
        for (name, html, expected, image_content) in [
            (
                "plain text link",
                format!("<p><a href=\"{href}\">Open next model</a></p>"),
                Some(href),
                false,
            ),
            (
                "ordinary unlinked image",
                format!("<p>{img}</p>"),
                None,
                true,
            ),
            (
                "image wrapped by anchor",
                format!("<p><a href=\"{href}\">{img}</a></p>"),
                Some(href),
                true,
            ),
            (
                "mixed inline linked image",
                format!("<p>Before <a href=\"{href}\"><strong>{img}</strong></a> After</p>"),
                Some(href),
                true,
            ),
            (
                "missing image wrapped by anchor",
                format!(
                    r#"<p><a href="{href}"><img src="modelica://Demo/Resources/missing.png" alt="Missing figure"></a></p>"#
                ),
                Some(href),
                false,
            ),
            (
                "block wrapped image",
                format!("<a href=\"{href}\"><div>{img}</div></a>"),
                Some(href),
                true,
            ),
            (
                "nested block wrapped image",
                format!("<a href=\"{href}\"><blockquote><div>{img}</div></blockquote></a>"),
                Some(href),
                true,
            ),
            (
                "block wrapped text",
                format!("<a href=\"{href}\"><div>Open next model</div></a>"),
                Some(href),
                false,
            ),
            (
                "list wrapped image",
                format!("<a href=\"{href}\"><ul><li>{img}</li></ul></a>"),
                Some(href),
                true,
            ),
            (
                "table wrapped image",
                format!("<a href=\"{href}\"><table><tr><td>{img}</td></tr></table></a>"),
                Some(href),
                true,
            ),
            (
                "preformatted text wrapped by anchor",
                format!("<a href=\"{href}\"><pre>Read example</pre></a>"),
                Some(href),
                false,
            ),
            (
                "unlinked sibling after block anchor",
                format!("<a href=\"{href}\"><div>Linked title</div></a><div>{img}</div>"),
                None,
                true,
            ),
            (
                "unlinked sibling after malformed inline ancestor close",
                format!("<p><code><a href=\"{href}\">I</code>Unlinked sibling text</p>"),
                None,
                false,
            ),
            (
                "outer link after child closes inner link",
                format!(
                    r#"<a href="{href}"><code><a href="modelica://Demo.Other"><div>I</a></div></code>Outer after child</a><p>Plain outside</p>"#
                ),
                Some(href),
                false,
            ),
        ] {
            let ctx = egui::Context::default();
            egui_extras::install_image_loaders(&ctx);
            let key = image_source_uri(&ctx, &path).unwrap();
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
            loop {
                match ctx
                    .try_load_image(&key, egui::load::SizeHint::Width(1024))
                    .unwrap()
                {
                    egui::load::ImagePoll::Ready { image } => {
                        assert_eq!(image.size, [80, 60]);
                        break;
                    }
                    egui::load::ImagePoll::Pending { .. } => {
                        assert!(std::time::Instant::now() < deadline, "image load timed out");
                        std::thread::sleep(std::time::Duration::from_millis(10));
                    }
                }
            }
            let parsed = crate::html::parse(&html);
            let mut click = None;
            let frame = |events, click: &mut Option<String>| {
                let mut doc = Ctx {
                    class: "Demo.Model",
                    roots: &roots,
                    find: String::new(),
                    clicked: None,
                };
                let mut origin = Pos2::ZERO;
                let input = RawInput {
                    screen_rect: Some(Rect::from_min_max(Pos2::ZERO, Pos2::new(400., 300.))),
                    events,
                    ..Default::default()
                };
                let mut output = ctx.run_ui(input, |ui| {
                    origin = ui.cursor().min;
                    blocks(ui, &parsed, &mut doc);
                });
                output.textures_delta.clear();
                *click = doc.clicked;
                (origin, output.shapes)
            };
            let (origin, shapes) = frame(vec![], &mut click);
            assert!(!shapes.is_empty());
            // Text bounds use actual glyph shapes; an image is a painted
            // textured rectangle even if a first-frame table layout shrinks it.
            let painted = shapes
                .iter()
                .filter_map(|shape| {
                    if image_content {
                        match &shape.shape {
                            egui::epaint::Shape::Rect(rect) if rect.brush.is_some() => {
                                Some(rect.rect)
                            }
                            _ => None,
                        }
                    } else {
                        let rect = shape.shape.visual_bounding_rect();
                        (rect.width() > 20. && rect.height() > 5. && rect.height() < 25.)
                            .then_some(rect)
                    }
                })
                .next()
                .unwrap_or_else(|| panic!("expected rendered content {name}: {shapes:?}"));
            let point = painted.center();
            frame(
                vec![
                    Event::PointerMoved(point),
                    Event::PointerButton {
                        pos: point,
                        button: PointerButton::Primary,
                        pressed: true,
                        modifiers: Modifiers::NONE,
                    },
                    Event::PointerButton {
                        pos: point,
                        button: PointerButton::Primary,
                        pressed: false,
                        modifiers: Modifiers::NONE,
                    },
                ],
                &mut click,
            );
            eprintln!("{name}: actual click={click:?}, expected={expected:?}, origin={origin:?}, point={point:?}, rendered shapes={}",shapes.len());
            results.push((name, click, expected));
        }
        let mismatches: Vec<_> = results
            .iter()
            .filter(|(_, actual, expected)| actual.as_deref() != *expected)
            .collect();
        assert!(mismatches.is_empty(), "{mismatches:?}");
    }
    #[test]
    fn editing_and_reopening_source_retains_image_anchor_and_other_annotation_bytes() {
        use crate::{app::OmolaApp, backend::Worker};
        let fixture = crate::library::modelica_uri_regression::Fixture::new();
        let path = fixture.0.join("A.mo");
        let source = r#"model A
  Real x;
  annotation(Documentation(info="<html><p><a href=\"modelica://Demo.Next\"><img src=\"modelica://Demo/Resources/figure.png\" alt=\"Old caption\" width=\"80\" height=\"60\"></a></p></html>", revisions="<html><p>Keep this revision</p></html>"), experiment(StopTime=2));
end A;
"#;
        std::fs::write(&path, source).unwrap();
        let mut app = OmolaApp::with_worker(Worker::spawn(fixture.0.join("worker"), || {}));
        app.open_file(path.clone());
        assert_eq!(app.active_class(), Some("A"));
        assert_eq!(app.replace_in_active("Old caption", "New caption"), Ok(1));
        app.save();
        let expected = source.replace("Old caption", "New caption");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), expected);
        app.close_active();
        assert!(app.documents.is_empty());
        app.open_file(path.clone());
        assert_eq!(app.documents[app.active_doc().unwrap()].text, expected);
        assert!(!app.documents[app.active_doc().unwrap()].dirty);
        // Exercise the existing internal class link endpoint without launching
        // external software. Interpretation by native OMC is not measured here.
        app.follow_link("A", "modelica://Demo.Next");
        assert_eq!(app.active_class(), Some("Demo.Next"));
    }
}
