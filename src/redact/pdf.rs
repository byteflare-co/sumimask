use super::{Line, Rect, Word, MAX_ARTIFACT};
use crate::{visual::run_tool, MaskError, Result, MAX_TEXT};
use flate2::{write::ZlibEncoder, Compression};
use image::{DynamicImage, ImageFormat, ImageReader, Limits, RgbImage};
use roxmltree::{Document, Node, ParsingOptions};
use std::io::{Cursor, Write};
use std::time::Instant;

const RENDER_SIDE: u32 = 2_400;
const MAX_RASTER_SIDE: u32 = RENDER_SIDE + 1;
const MAX_RASTER_BYTES: usize = 3 * (MAX_RASTER_SIDE as usize).pow(2) + 64;
const INVALID_GEOMETRY: MaskError = MaskError("invalid PDF page or word geometry");
const INVALID_LAYOUT: MaskError = MaskError("invalid PDF text layout");
const OUTPUT_LIMIT: MaskError = MaskError("redacted PDF exceeds size limit");

type Points = (f64, f64);

pub(super) fn render(
    data: &[u8],
    page: usize,
    deadline: Instant,
) -> Result<(RgbImage, Vec<Line>, Points)> {
    if page == 0 {
        return Err(INVALID_GEOMETRY);
    }
    let page = page.to_string();
    let side = RENDER_SIDE.to_string();
    // Match the visible page. Rendering MediaBox could reveal content hidden by cropping.
    let raster = run_tool(
        "pdftoppm",
        &[
            "-f",
            &page,
            "-l",
            &page,
            "-singlefile",
            "-cropbox",
            "-scale-to",
            &side,
            "-",
        ],
        data,
        MAX_RASTER_BYTES,
        deadline,
    )?;
    let mut reader = ImageReader::with_format(Cursor::new(raster), ImageFormat::Pnm);
    let mut limits = Limits::default();
    limits.max_image_width = Some(MAX_RASTER_SIDE);
    limits.max_image_height = Some(MAX_RASTER_SIDE);
    limits.max_alloc = Some(MAX_RASTER_BYTES as u64);
    reader.limits(limits);
    let DynamicImage::ImageRgb8(image) = reader
        .decode()
        .map_err(|_| MaskError("invalid PDF page raster"))?
    else {
        return Err(MaskError("invalid PDF page raster"));
    };
    let layout = run_tool(
        "pdftotext",
        &[
            "-f",
            &page,
            "-l",
            &page,
            "-bbox-layout",
            "-cropbox",
            "-enc",
            "UTF-8",
            "-",
            "-",
        ],
        data,
        MAX_TEXT,
        deadline,
    )?;
    let (lines, points) = native_layout(&layout, image.dimensions())?;
    Ok((image, lines, points))
}

fn native_layout(layout: &[u8], raster: (u32, u32)) -> Result<(Vec<Line>, Points)> {
    let xml = std::str::from_utf8(layout).map_err(|_| INVALID_LAYOUT)?;
    // Poppler emits an XHTML doctype. No external entity resolver is supplied.
    let doc = Document::parse_with_options(
        xml,
        ParsingOptions {
            allow_dtd: true,
            ..ParsingOptions::default()
        },
    )
    .map_err(|_| INVALID_LAYOUT)?;
    let mut pages = doc.descendants().filter(|node| node.has_tag_name("page"));
    let page = pages.next().ok_or(INVALID_LAYOUT)?;
    if pages.next().is_some() {
        return Err(INVALID_LAYOUT);
    }
    let (points, scale) = raster_geometry(
        (attribute(page, "width")?, attribute(page, "height")?),
        raster,
    )?;

    let mut lines = Vec::new();
    let mut word_count = 0;
    for line in page.descendants().filter(|node| node.has_tag_name("line")) {
        let mut words = Vec::new();
        for word in line.children().filter(|node| node.has_tag_name("word")) {
            word_count += 1;
            if word.children().any(|node| !node.is_text()) {
                return Err(INVALID_LAYOUT);
            }
            let text = word.text().unwrap_or_default();
            if !text.trim().is_empty() {
                words.push(Word {
                    text: text.to_owned(),
                    rect: word_rect(word, scale, raster)?,
                });
            }
        }
        if !words.is_empty() {
            lines.push(words);
        }
    }
    if word_count
        != page
            .descendants()
            .filter(|node| node.has_tag_name("word"))
            .count()
    {
        return Err(INVALID_LAYOUT);
    }
    Ok((lines, points))
}

fn attribute(node: Node<'_, '_>, name: &str) -> Result<f64> {
    node.attribute(name)
        .and_then(|value| value.parse::<f64>().ok())
        .filter(|value| value.is_finite())
        .ok_or(INVALID_GEOMETRY)
}

fn raster_geometry(points: Points, (width, height): (u32, u32)) -> Result<(Points, f64)> {
    // A square raster cannot disambiguate the orientation of near-square dimensions.
    if points.0 <= 0.0
        || points.1 <= 0.0
        || width == 0
        || height == 0
        || (width == height && points.0 != points.1)
    {
        return Err(INVALID_GEOMETRY);
    }
    let scale = f64::from(RENDER_SIDE) / points.0.max(points.1);
    // Poppler's word coordinates already include page rotation and origin
    // translation, while the enclosing page dimensions can be unrotated.
    let orientations = [points, (points.1, points.0)];
    let error = |(w, h): Points| {
        (w * scale - f64::from(width))
            .abs()
            .max((h * scale - f64::from(height)).abs())
    };
    let points = if error(orientations[0]) <= error(orientations[1]) {
        orientations[0]
    } else {
        orientations[1]
    };
    // The raster rounds up to whole pixels, and bbox dimensions have six decimals.
    if !scale.is_finite() || error(points) > 1.01 {
        return Err(INVALID_GEOMETRY);
    }
    Ok((points, scale))
}

fn word_rect(word: Node<'_, '_>, scale: f64, (width, height): (u32, u32)) -> Result<Rect> {
    let bounds = |min, max, size: u32| -> Result<(u32, u32)> {
        let min = attribute(word, min)? * scale;
        let max = attribute(word, max)? * scale;
        let limit = f64::from(size);
        if !min.is_finite() || !max.is_finite() || min >= max || min >= limit || max <= 0.0 {
            return Err(INVALID_GEOMETRY);
        }
        Ok((min.floor().max(0.0) as u32, max.ceil().min(limit) as u32))
    };
    let (x, right) = bounds("xMin", "xMax", width)?;
    let (y, bottom) = bounds("yMin", "yMax", height)?;
    Ok(Rect {
        x,
        y,
        w: right - x,
        h: bottom - y,
    })
}

pub(super) struct Pdf {
    bytes: Vec<u8>,
    offsets: Vec<usize>,
}

impl Pdf {
    pub(super) fn new() -> Self {
        Self {
            bytes: b"%PDF-1.4\n%\xe2\xe3\xcf\xd3\n".to_vec(),
            offsets: vec![0; 3],
        }
    }

    pub(super) fn add(&mut self, image: &RgbImage, points: Points) -> Result<()> {
        let (width, height) = image.dimensions();
        let (page_width, page_height) = points;
        if width == 0
            || height == 0
            || width > MAX_RASTER_SIDE
            || height > MAX_RASTER_SIDE
            || !page_width.is_finite()
            || !page_height.is_finite()
            || page_width < 0.000001
            || page_height < 0.000001
        {
            return Err(INVALID_GEOMETRY);
        }

        let mut encoder = ZlibEncoder::new(Vec::new(), Compression::fast());
        encoder
            .write_all(image.as_raw())
            .map_err(|_| MaskError("could not compress redacted PDF image"))?;
        let compressed = encoder
            .finish()
            .map_err(|_| MaskError("could not compress redacted PDF image"))?;

        let page = self.offsets.len();
        let contents = page + 1;
        let raster = page + 2;
        let page_size = format!("{page_width:.6} {page_height:.6}");
        let page_dict = format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 {page_size}] \
             /Resources << /XObject << /Im0 {raster} 0 R >> >> /Contents {contents} 0 R >>"
        );
        let draw = format!("q\n{page_width:.6} 0 0 {page_height:.6} 0 0 cm\n/Im0 Do\nQ\n");
        let draw_dict = format!("<< /Length {} >>", draw.len());
        let raster_dict = format!(
            "<< /Type /XObject /Subtype /Image /Width {width} /Height {height} \
             /ColorSpace /DeviceRGB /BitsPerComponent 8 /Filter /FlateDecode /Length {} >>",
            compressed.len()
        );
        let object_bytes =
            page_dict.len() + draw_dict.len() + draw.len() + raster_dict.len() + compressed.len();
        // Leave room for the three object headers and stream delimiters.
        if self.bytes.len() + object_bytes + 128 > MAX_ARTIFACT {
            return Err(OUTPUT_LIMIT);
        }
        self.offsets.extend_from_slice(&[0; 3]);
        self.object(page, &page_dict, None);
        self.object(contents, &draw_dict, Some(draw.as_bytes()));
        self.object(raster, &raster_dict, Some(&compressed));
        Ok(())
    }

    pub(super) fn finish(mut self) -> Result<Vec<u8>> {
        if self.offsets.len() == 3 {
            return Err(MaskError("cannot create an empty redacted PDF"));
        }
        self.object(1, "<< /Type /Catalog /Pages 2 0 R >>", None);
        let kids: String = (3..self.offsets.len())
            .step_by(3)
            .map(|page| format!("{page} 0 R "))
            .collect();
        let count = (self.offsets.len() - 3) / 3;
        self.object(
            2,
            &format!("<< /Type /Pages /Count {count} /Kids [{kids}] >>"),
            None,
        );
        let xref = self.bytes.len();
        let size = self.offsets.len();
        writeln!(self.bytes, "xref\n0 {size}\n0000000000 65535 f ").unwrap();
        for offset in &self.offsets[1..] {
            writeln!(self.bytes, "{offset:010} 00000 n ").unwrap();
        }
        writeln!(
            self.bytes,
            "trailer\n<< /Size {size} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF"
        )
        .unwrap();
        if self.bytes.len() > MAX_ARTIFACT {
            return Err(OUTPUT_LIMIT);
        }
        Ok(self.bytes)
    }

    fn object(&mut self, id: usize, dict: &str, stream: Option<&[u8]>) {
        self.offsets[id] = self.bytes.len();
        // In-memory Vec writes cannot return an I/O error.
        writeln!(self.bytes, "{id} 0 obj\n{dict}").unwrap();
        if let Some(stream) = stream {
            self.bytes.extend_from_slice(b"stream\n");
            self.bytes.extend_from_slice(stream);
            self.bytes.extend_from_slice(b"\nendstream\n");
        }
        self.bytes.extend_from_slice(b"endobj\n");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::read::ZlibDecoder;
    use std::io::Read;

    #[test]
    fn reads_rotated_layout_with_doctype_and_separate_lines() {
        let xml = r#"<!DOCTYPE html PUBLIC "-//W3C//DTD XHTML 1.0 Transitional//EN"
            "http://www.w3.org/TR/xhtml1/DTD/xhtml1-transitional.dtd">
            <html xmlns="http://www.w3.org/1999/xhtml"><body><doc>
            <page width="400.250000" height="300.375000">
              <flow><block><line>
                <word xMin="76.524" yMin="50.125" xMax="93.174" yMax="152.131">Ａ&amp;Ｂ</word>
              </line></block></flow>
              <flow><block><line>
                <word xMin="10" yMin="20" xMax="30" yMax="40">別の行</word>
              </line></block></flow>
            </page></doc></body></html>"#;
        let (lines, points) = native_layout(xml.as_bytes(), (1802, 2400)).unwrap();
        assert_eq!(points, (300.375, 400.25));
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0][0].text, "Ａ&Ｂ");
        assert_eq!(
            lines[0][0].rect,
            Rect {
                x: 458,
                y: 300,
                w: 101,
                h: 613
            }
        );
        assert_eq!(lines[1][0].text, "別の行");
    }

    #[test]
    fn allows_blank_native_layout_but_rejects_unmappable_words() {
        let page = br#"<page width="300" height="400"/>"#;
        assert!(native_layout(page, (1800, 2400)).unwrap().0.is_empty());
        assert!(native_layout(page, (1600, 2400)).is_err());
        assert!(raster_geometry((300.0, 299.99), (2400, 2400)).is_err());
        let layout = br#"<page width="300" height="400"><line>
            <word xMin="310" yMin="20" xMax="320" yMax="40">off-page</word>
            </line></page>"#;
        assert!(native_layout(layout, (1800, 2400)).is_err());
    }

    #[test]
    fn writes_only_rgb_image_streams_and_page_drawing_commands() {
        let pixels = vec![0, 0, 0, 80, 90, 100, 255, 255, 255, 150, 25, 30];
        let image = RgbImage::from_raw(2, 2, pixels.clone()).unwrap();
        let mut pdf = Pdf::new();
        pdf.add(&image, (100.5, 90.25)).unwrap();
        pdf.add(&image, (90.25, 100.5)).unwrap();
        let output = pdf.finish().unwrap();
        let mut rest = output.as_slice();
        let image_marker = b"/Subtype /Image";
        let stream_marker = b"\nstream\n";
        for _ in 0..2 {
            let image_at = rest
                .windows(image_marker.len())
                .position(|w| w == image_marker)
                .unwrap();
            let stream_at = rest[image_at..]
                .windows(stream_marker.len())
                .position(|w| w == stream_marker)
                .unwrap()
                + image_at
                + stream_marker.len();
            rest = &rest[stream_at..];
            let mut decoded = Vec::new();
            let mut decoder = ZlibDecoder::new(rest);
            decoder.read_to_end(&mut decoded).unwrap();
            assert_eq!(decoded, pixels);
            rest = &rest[decoder.total_in() as usize..];
        }
        let text = String::from_utf8_lossy(&output);
        assert!(text.contains("/Count 2 /Kids [3 0 R 6 0 R "));
        assert!(text.contains("/MediaBox [0 0 100.500000 90.250000]"));
        assert!(text.contains("/MediaBox [0 0 90.250000 100.500000]"));
        assert!(Pdf::new().finish().is_err());
    }
}
