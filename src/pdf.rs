//! PDF rendering with Typst (G-05, D-033, D-051; ARCHITECTURE §6).
//!
//! The only entry point is [`render`]: a template name, the document's snapshot as JSON
//! and an optional logo give the PDF bytes. Templates, fonts and the snapshot are all the
//! input there is (no clock, no files), so the same snapshot renders the same document.
//! `typst-as-lib`'s API still changes between versions; it is used only in this module.

use std::sync::LazyLock;

use typst::foundations::{Bytes, Dict, IntoValue, Value};
use typst_as_lib::TypstEngine;
use typst_layout::PagedDocument;

/// Template sources, embedded in the binary.
const SOURCES: [(&str, &str); 8] = [
    ("common.typ", include_str!("../templates/pdf/common.typ")),
    ("nota.typ", include_str!("../templates/pdf/nota.typ")),
    ("resep.typ", include_str!("../templates/pdf/resep.typ")),
    (
        "surat_sakit.typ",
        include_str!("../templates/pdf/surat_sakit.typ"),
    ),
    ("consent.typ", include_str!("../templates/pdf/consent.typ")),
    (
        "visit_summary.typ",
        include_str!("../templates/pdf/visit_summary.typ"),
    ),
    ("sop.typ", include_str!("../templates/pdf/sop.typ")),
    (
        "paper_form.typ",
        include_str!("../templates/pdf/paper_form.typ"),
    ),
];

static ENGINE: LazyLock<TypstEngine> = LazyLock::new(|| {
    TypstEngine::builder()
        .fonts(typst_assets::fonts())
        .with_static_source_file_resolver(SOURCES)
        .build()
});

/// A4 in points (D-033).
pub const A4_WIDTH_PT: f64 = 595.2756;
pub const A4_HEIGHT_PT: f64 = 841.8898;
/// The printable area: the page minus 10 mm on every side, which office printers can
/// reach. Templates keep body text inside 2 cm margins and the page header and footer
/// inside this area.
pub const PRINTABLE_INSET_PT: f64 = 28.3465;

/// The input of one rendering.
pub struct Input<'a> {
    /// Template file name without `.typ`.
    pub template: &'a str,
    /// The document snapshot (JSON object).
    pub snapshot: &'a serde_json::Value,
    /// The clinic logo (PNG or JPEG), if the snapshot names one.
    pub logo: Option<&'a [u8]>,
    /// Print the "BATAL" (void) mark.
    pub void: bool,
}

fn inputs(input: &Input<'_>) -> anyhow::Result<Dict> {
    let mut d = Dict::new();
    d.insert(
        "data".into(),
        Value::Str(serde_json::to_string(input.snapshot)?.as_str().into()),
    );
    d.insert("void".into(), input.void.into_value());
    if let Some(logo) = input.logo {
        d.insert("logo".into(), Value::Bytes(Bytes::new(logo.to_vec())));
    }
    Ok(d)
}

/// Lays the document out without exporting it (tests inspect pages and text positions).
pub fn layout(input: &Input<'_>) -> anyhow::Result<PagedDocument> {
    anyhow::ensure!(
        SOURCES
            .iter()
            .any(|(n, _)| n.strip_suffix(".typ") == Some(input.template)),
        "unknown template {}",
        input.template
    );
    let file = format!("{}.typ", input.template);
    ENGINE
        .compile_with_input(file.as_str(), inputs(input)?)
        .output
        .map_err(|e| anyhow::anyhow!("typst: {e}"))
}

/// Renders a document to PDF. CPU-bound: call it from a blocking task.
pub fn render(input: &Input<'_>) -> anyhow::Result<Vec<u8>> {
    let doc = layout(input)?;
    typst_pdf::pdf(&doc, &typst_pdf::PdfOptions::default())
        .map_err(|e| anyhow::anyhow!("typst pdf: {e:?}"))
}

/// [`render`] on the blocking thread pool.
pub async fn render_async(
    template: String,
    snapshot: serde_json::Value,
    logo: Option<Vec<u8>>,
    void: bool,
) -> anyhow::Result<Vec<u8>> {
    tokio::task::spawn_blocking(move || {
        render(&Input {
            template: &template,
            snapshot: &snapshot,
            logo: logo.as_deref(),
            void,
        })
    })
    .await?
}

/// What [`check_layout`] found.
pub struct LayoutReport {
    /// Width and height of each page, in points.
    pub sizes: Vec<(f64, f64)>,
    /// Text runs outside the printable area ([`PRINTABLE_INSET_PT`]): (page, text).
    pub outside: Vec<(usize, String)>,
}

/// Page sizes and text outside the printable area. Used by the layout tests.
pub fn check_layout(doc: &PagedDocument) -> LayoutReport {
    use typst::layout::{Frame, FrameItem, Point, Transform};

    fn walk(
        frame: &Frame,
        ts: Transform,
        page: usize,
        bounds: (f64, f64, f64, f64),
        out: &mut Vec<(usize, String)>,
    ) {
        for (pos, item) in frame.items() {
            match item {
                FrameItem::Group(g) => {
                    let ts = ts
                        .pre_concat(Transform::translate(pos.x, pos.y))
                        .pre_concat(g.transform);
                    walk(&g.frame, ts, page, bounds, out);
                }
                FrameItem::Text(t) => {
                    // Text decorations aside, a run lies on its baseline from x to x + width.
                    let start = pos.transform(ts);
                    let end = Point::new(pos.x + t.width(), pos.y).transform(ts);
                    let (x0, y0, x1, y1) = bounds;
                    let eps = 0.5;
                    let inside = |p: Point| {
                        p.x.to_pt() >= x0 - eps
                            && p.x.to_pt() <= x1 + eps
                            && p.y.to_pt() >= y0 - eps
                            && p.y.to_pt() <= y1 + eps
                    };
                    if !inside(start) || !inside(end) {
                        out.push((page, t.text.to_string()));
                    }
                }
                _ => {}
            }
        }
    }

    let mut sizes = vec![];
    let mut outside = vec![];
    for (i, page) in doc.pages().iter().enumerate() {
        let size = page.frame.size();
        let (w, h) = (size.x.to_pt(), size.y.to_pt());
        sizes.push((w, h));
        let m = PRINTABLE_INSET_PT;
        let bounds = (m, m, w - m, h - m);
        walk(
            &page.frame,
            Transform::identity(),
            i + 1,
            bounds,
            &mut outside,
        );
    }
    LayoutReport { sizes, outside }
}

/// Every text run of the document, page by page, in layout order (tests).
pub fn texts(doc: &PagedDocument) -> Vec<Vec<String>> {
    use typst::layout::{Frame, FrameItem};
    fn walk(frame: &Frame, out: &mut Vec<String>) {
        for (_, item) in frame.items() {
            match item {
                FrameItem::Group(g) => walk(&g.frame, out),
                FrameItem::Text(t) => out.push(t.text.to_string()),
                _ => {}
            }
        }
    }
    doc.pages()
        .iter()
        .map(|p| {
            let mut v = vec![];
            walk(&p.frame, &mut v);
            v
        })
        .collect()
}
