//! `cargo xtask store [<shots>]` (STORE-17, STORE-18): draws the store listing's images into
//! `fastlane/metadata/android/<language>/images/`.
//!
//! The artwork is in `packaging/store/`: one SVG template per image and `listing.json`, the words on them in each
//! store language. Without `<shots>` it draws the icon and the feature graphic. With it, the screenshots too, from the
//! captures of `store-screenshots.yml` (`<shots>/{phone,tablet}/<language>/<n>.png`, each exactly as large as its place
//! in the template, so the app's pixels are never scaled).
//!
//! Like the icons, the images are committed and never drawn by the build or `cargo xtask verify`; the tests check that
//! every language has every caption and that each one fits.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;

use anyhow::{Context, Result, anyhow, bail};
use resvg::{tiny_skia, usvg};
use serde::Deserialize;

pub(crate) const USAGE: &str = "cargo xtask store [<shots>]";

const ART: &str = "packaging/store";
const LISTINGS: &str = "fastlane/metadata/android";
/// The captions' face: the app's own.
const FONT: &str = "crates/app-theme/assets/fonts/Geist[wght].ttf";
/// Letter spacing and capital height, in em.
const TRACKING: f32 = -0.04;
const CAPITALS: f32 = 0.71;

/// The colours of a sheet: the app's light theme lies on white paper, its dark theme on ink.
struct Paper {
    paper: &'static str,
    ink: &'static str,
    grey: &'static str,
}

const DAY: Paper = Paper {
    paper: "#ffffff",
    ink: "#0e0e0e",
    grey: "#8f8f8f",
};
const NIGHT: Paper = Paper {
    paper: "#0e0e0e",
    ink: "#ffffff",
    grey: "#6f6f6f",
};

/// The screenshots, in the order of `StoreScreenshotsTest`: the theme each is shot in.
const PHONE: [&Paper; 7] = [&DAY, &DAY, &NIGHT, &DAY, &DAY, &DAY, &DAY];
const TABLET: [&Paper; 4] = [&DAY, &NIGHT, &DAY, &DAY];
/// The size of a capture: its place in `phone.svg` and `tablet.svg`.
const PHONE_SHOT: (u32, u32) = (984, 1452);
const TABLET_SHOT: (u32, u32) = (1824, 984);

/// The words of one store language.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Listing {
    /// The feature graphic's address: a key and a value per line.
    feature: [[String; 2]; 3],
    /// A caption per phone screenshot, one or two lines.
    phone: [String; PHONE.len()],
}

pub(crate) fn run(args: &[String]) -> Result<()> {
    let shots = match args {
        [] => None,
        [shots] => Some(Path::new(shots)),
        _ => bail!("usage: {USAGE}"),
    };
    let root = crate::workspace_root()?;
    let art = Art::load(&root)?;
    // One thread a language: compressing the images is most of the work.
    std::thread::scope(|scope| {
        let drawing: Vec<_> = art
            .listings
            .iter()
            .map(|(language, words)| {
                let (art, root) = (&art, &root);
                scope.spawn(move || {
                    draw(art, root, language, words, shots)
                        .with_context(|| format!("the images of {language}"))
                })
            })
            .collect();
        drawing.into_iter().try_for_each(|thread| {
            thread
                .join()
                .map_err(|_| anyhow!("a drawing thread panicked"))?
        })
    })
}

/// Draws every image of one language.
fn draw(
    art: &Art,
    root: &Path,
    language: &str,
    words: &Listing,
    shots: Option<&Path>,
) -> Result<()> {
    let images = root.join(LISTINGS).join(language).join("images");
    std::fs::create_dir_all(&images)?;
    // Play wants the icon as a 32-bit PNG and every other image without alpha.
    std::fs::write(
        images.join("icon.png"),
        art.render(&art.icon, None)?.encode_png()?,
    )?;
    let feature = art.render(&art.feature(&words.feature)?, None)?;
    std::fs::write(images.join("featureGraphic.png"), opaque_png(&feature)?)?;
    if let Some(shots) = shots {
        let size = art.caption_size(&words.phone)?;
        let mut phone = Vec::new();
        for ((paper, caption), n) in PHONE.iter().zip(&words.phone).zip(1..) {
            let shot = capture(shots, "phone", language, n, PHONE_SHOT)?;
            let sheet = art.render(&art.phone(paper, caption, size)?, Some(shot))?;
            phone.push(opaque_png(&sheet)?);
        }
        let mut tablet = Vec::new();
        for (paper, n) in TABLET.iter().zip(1..) {
            let shot = capture(shots, "tablet", language, n, TABLET_SHOT)?;
            let sheet = art.render(&filled(&art.tablet, &colours(paper))?, Some(shot))?;
            tablet.push(opaque_png(&sheet)?);
        }
        replace(&images.join("phoneScreenshots"), &phone)?;
        // Play has a slot for each tablet size; git keeps equal files once.
        replace(&images.join("sevenInchScreenshots"), &tablet)?;
        replace(&images.join("tenInchScreenshots"), &tablet)?;
    }
    let mut out = std::io::stdout().lock();
    std::io::Write::write_fmt(&mut out, format_args!("drew {}\n", images.display()))?;
    Ok(())
}

/// Reads a capture and checks its size.
fn capture(
    shots: &Path,
    device: &str,
    language: &str,
    n: usize,
    size: (u32, u32),
) -> Result<Vec<u8>> {
    let path = shots.join(device).join(language).join(format!("{n}.png"));
    let png = std::fs::read(&path).with_context(|| format!("reading {}", path.display()))?;
    let pixmap = tiny_skia::Pixmap::decode_png(&png)
        .with_context(|| format!("decoding {}", path.display()))?;
    let actual = (pixmap.width(), pixmap.height());
    if actual != size {
        bail!("{} is {actual:?}, not {size:?}", path.display());
    }
    Ok(png)
}

/// Writes `pngs` as `1.png`, `2.png`, … in `dir`, in place of what was there.
fn replace(dir: &Path, pngs: &[Vec<u8>]) -> Result<()> {
    if dir.exists() {
        std::fs::remove_dir_all(dir)?;
    }
    std::fs::create_dir_all(dir)?;
    for (png, n) in pngs.iter().zip(1..) {
        std::fs::write(dir.join(format!("{n}.png")), png)?;
    }
    Ok(())
}

/// The templates, the words and the font.
struct Art {
    icon: String,
    feature: String,
    phone: String,
    tablet: String,
    listings: BTreeMap<String, Listing>,
    fonts: Arc<usvg::fontdb::Database>,
}

impl Art {
    fn load(root: &Path) -> Result<Self> {
        let read = |name: &str| {
            let path = root.join(ART).join(name);
            std::fs::read_to_string(&path).with_context(|| format!("reading {}", path.display()))
        };
        let mut fonts = usvg::fontdb::Database::new();
        fonts.load_font_data(
            std::fs::read(root.join(FONT)).with_context(|| format!("reading {FONT}"))?,
        );
        Ok(Self {
            icon: read("icon.svg")?,
            feature: read("feature.svg")?,
            phone: read("phone.svg")?,
            tablet: read("tablet.svg")?,
            listings: serde_json::from_str(&read("listing.json")?).context("listing.json")?,
            fonts: Arc::new(fonts),
        })
    }

    /// The feature graphic with the address `lines`, as large as its letter allows.
    fn feature(&self, lines: &[[String; 2]; 3]) -> Result<String> {
        // The letter's inside: from x 140 for 744 px, and from its top edge to the pocket's.
        const LEFT: f32 = 140.0;
        const ROOM: f32 = 744.0;
        const MIDDLE: f32 = 197.0;
        const GAP: f32 = 0.34;
        let (mut keys, mut values) = (0f32, 0f32);
        for [key, value] in lines {
            keys = keys.max(self.width(key)?);
            values = values.max(self.width(value)?);
        }
        let size = (ROOM / (keys + GAP + values)).min(80.0);
        let y = baselines(MIDDLE, size, 1.1, 3);
        let mut fields = vec![
            ("size", px(size)),
            ("tracking", px(size * TRACKING)),
            ("x", px(LEFT + (keys + GAP) * size)),
        ];
        let names = [
            ("key1", "value1", "y1"),
            ("key2", "value2", "y2"),
            ("key3", "value3", "y3"),
        ];
        for (([key, value], (k, v, at)), y) in lines.iter().zip(names).zip(y) {
            fields.extend([(k, escaped(key)), (v, escaped(value)), (at, px(y))]);
        }
        filled(&self.feature, &fields)
    }

    /// A phone screenshot's sheet with `caption` in `size` px.
    fn phone(&self, paper: &Paper, caption: &str, size: f32) -> Result<String> {
        let lines: Vec<&str> = caption.lines().collect();
        // Between the border and the rule: y 48 to 412.
        let y = baselines(230.0, size, 1.04, lines.len());
        let mut fields = colours(paper);
        fields.extend([("size", px(size)), ("tracking", px(size * TRACKING))]);
        for (n, (line, at)) in [("line1", "y1"), ("line2", "y2")].into_iter().enumerate() {
            fields.push((line, escaped(lines.get(n).copied().unwrap_or_default())));
            fields.push((at, px(y.get(n).copied().unwrap_or_default())));
        }
        filled(&self.phone, &fields)
    }

    /// The size of one language's captions, the same on every screenshot: the longest line fills the sheet, and none is
    /// set larger than 108 px.
    fn caption_size(&self, captions: &[String]) -> Result<f32> {
        const ROOM: f32 = 896.0;
        let mut widest = 0f32;
        for line in captions.iter().flat_map(|caption| caption.lines()) {
            widest = widest.max(self.width(line)?);
        }
        Ok((ROOM / widest).min(108.0))
    }

    /// The width of `text` in em, as the templates set it.
    fn width(&self, text: &str) -> Result<f32> {
        const SIZE: f32 = 100.0;
        let svg = format!(
            r#"<svg xmlns="http://www.w3.org/2000/svg" width="9000" height="200"><text x="0" y="100" font-family="Geist" font-weight="600" font-size="{SIZE}" letter-spacing="{}">{}</text></svg>"#,
            SIZE * TRACKING,
            escaped(text),
        );
        let tree = self.tree(&svg, None)?;
        let bounds = tree.root().abs_bounding_box();
        let bounds = bounds.ok_or_else(|| anyhow!("no glyphs for {text:?}: is the font there?"))?;
        Ok(bounds.width() / SIZE)
    }

    fn tree(&self, svg: &str, shot: Option<Vec<u8>>) -> Result<usvg::Tree> {
        let shot = shot.map(Arc::new);
        let options = usvg::Options {
            fontdb: Arc::clone(&self.fonts),
            image_href_resolver: usvg::ImageHrefResolver {
                resolve_string: Box::new(move |href, _| {
                    let shot = shot.as_ref().filter(|_| href == "shot")?;
                    Some(usvg::ImageKind::PNG(Arc::clone(shot)))
                }),
                ..usvg::ImageHrefResolver::default()
            },
            ..usvg::Options::default()
        };
        Ok(usvg::Tree::from_str(svg, &options)?)
    }

    /// `svg` drawn at its own size.
    fn render(&self, svg: &str, shot: Option<Vec<u8>>) -> Result<tiny_skia::Pixmap> {
        let tree = self.tree(svg, shot)?;
        let size = tree.size().to_int_size();
        let mut pixmap = tiny_skia::Pixmap::new(size.width(), size.height())
            .ok_or_else(|| anyhow!("an empty image"))?;
        resvg::render(
            &tree,
            tiny_skia::Transform::identity(),
            &mut pixmap.as_mut(),
        );
        Ok(pixmap)
    }
}

/// `pixmap`, which is opaque, as an 8-bit RGB PNG: with the row filter that makes it smallest, since there are many of
/// them in the repository.
fn opaque_png(pixmap: &tiny_skia::Pixmap) -> Result<Vec<u8>> {
    // Premultiplied colour equals straight colour at alpha 255.
    let rgb: Vec<u8> = pixmap
        .data()
        .as_chunks::<4>()
        .0
        .iter()
        .flat_map(|px| [px[0], px[1], px[2]])
        .collect();
    let mut smallest: Option<Vec<u8>> = None;
    for filter in [
        png::Filter::NoFilter,
        png::Filter::Sub,
        png::Filter::Up,
        png::Filter::Adaptive,
    ] {
        let mut out = Vec::new();
        let mut encoder = png::Encoder::new(&mut out, pixmap.width(), pixmap.height());
        encoder.set_color(png::ColorType::Rgb);
        encoder.set_depth(png::BitDepth::Eight);
        encoder.set_compression(png::Compression::High);
        encoder.set_filter(filter);
        let mut writer = encoder.write_header()?;
        writer.write_image_data(&rgb)?;
        writer.finish()?;
        if smallest.as_ref().is_none_or(|png| out.len() < png.len()) {
            smallest = Some(out);
        }
    }
    smallest.ok_or_else(|| anyhow!("no PNG"))
}

/// The baselines of `lines` lines of `size` px text, `leading` em apart, whose capitals and last baseline are centred
/// on `middle`.
fn baselines(middle: f32, size: f32, leading: f32, lines: usize) -> Vec<f32> {
    let below = (lines.saturating_sub(1)) as f32 * leading;
    let first = middle + (CAPITALS - below) / 2.0 * size;
    (0..lines)
        .map(|n| first + n as f32 * leading * size)
        .collect()
}

fn colours(paper: &Paper) -> Vec<(&'static str, String)> {
    vec![
        ("paper", paper.paper.to_owned()),
        ("ink", paper.ink.to_owned()),
        ("grey", paper.grey.to_owned()),
    ]
}

/// `template` with each `{{name}}` replaced; one left over is an error.
fn filled(template: &str, fields: &[(&str, String)]) -> Result<String> {
    let mut svg = template.to_owned();
    for (name, value) in fields {
        svg = svg.replace(&format!("{{{{{name}}}}}"), value);
    }
    if let Some(at) = svg.find("{{") {
        bail!("not filled in: {:?}", svg.get(at..at + 20).unwrap_or("{{"));
    }
    Ok(svg)
}

fn escaped(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;")
}

fn px(value: f32) -> String {
    format!("{value:.2}")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn art() -> Art {
        Art::load(&crate::workspace_root().unwrap()).unwrap()
    }

    #[test]
    fn every_store_language_has_its_words() {
        let art = art();
        let mut languages: Vec<String> =
            std::fs::read_dir(crate::workspace_root().unwrap().join(LISTINGS))
                .unwrap()
                .map(|entry| entry.unwrap().file_name().into_string().unwrap())
                .collect();
        languages.sort();
        assert_eq!(art.listings.keys().cloned().collect::<Vec<_>>(), languages);
    }

    #[test]
    fn every_caption_is_one_or_two_lines_and_large_enough_to_read() {
        let art = art();
        for (language, words) in &art.listings {
            for caption in &words.phone {
                let lines = caption.lines().count();
                assert!((1..=2).contains(&lines), "{language}: {caption:?}");
            }
            // A third of this on a phone's listing page.
            let size = art.caption_size(&words.phone).unwrap();
            assert!(
                size >= 80.0,
                "{language}: the captions are set in {size} px"
            );
        }
    }

    #[test]
    fn every_template_fills_in_and_parses() {
        let art = art();
        for words in art.listings.values() {
            art.tree(&art.feature(&words.feature).unwrap(), None)
                .unwrap();
            for (paper, caption) in PHONE.iter().zip(&words.phone) {
                art.tree(&art.phone(paper, caption, 90.0).unwrap(), None)
                    .unwrap();
            }
        }
        for paper in TABLET {
            art.tree(&filled(&art.tablet, &colours(paper)).unwrap(), None)
                .unwrap();
        }
        assert!(filled("{{size}} {{x}}", &[("size", px(1.0))]).is_err());
    }

    /// The launcher, the notifications and the stores show one mark.
    #[test]
    fn android_draws_the_store_icon_s_mark() {
        let root = crate::workspace_root().unwrap();
        let mark = |file: &str, attribute: &str| {
            let text = std::fs::read_to_string(root.join(file)).unwrap();
            let (_, rest) = text.split_once(attribute).unwrap();
            let (path, _) = rest.split_once('"').unwrap();
            path.replace(',', " ")
        };
        let store = mark("packaging/store/icon.svg", " d=\"");
        for icon in ["ic_launcher_foreground", "ic_notification"] {
            let file = format!("android/app/src/main/res/drawable/{icon}.xml");
            assert_eq!(mark(&file, "android:pathData=\""), store, "{icon}");
        }
    }

    /// The captures land pixel for pixel: their size is their place's in the template.
    #[test]
    fn a_capture_has_the_size_of_its_place() {
        let art = art();
        for (template, (width, height)) in [(&art.phone, PHONE_SHOT), (&art.tablet, TABLET_SHOT)] {
            let place = format!(r#"width="{width}" height="{height}" href="shot""#);
            assert!(template.contains(&place), "{place}");
        }
    }
}
