//! `cargo xtask store [<shots>]` (STORE-17, STORE-18): draws the store listing's images into
//! `fastlane/metadata/android/<language>/images/`.
//!
//! The artwork is in `packaging/store/`: the logo and the banner, a template for a slide of each carousel (`phone.svg`,
//! `tablet.svg`) and `listing.json`, the words of the five slides in each store language. Without `<shots>` it draws the
//! icon and the feature graphic. With it, the carousels too, from the captures of `store-screenshots.yml`
//! (`<shots>/{phone,tablet,desktop}/<language>/<n>.png`): [`PHONE`] and [`TABLET`] say which capture stands where, each
//! in a device drawn around it ([`Kind`]).
//!
//! Like the icons, the images are committed and never drawn by the build or `cargo xtask verify`; the tests check that
//! every language has every word and that the words fit.

use std::collections::{BTreeMap, HashMap};
use std::fmt::Write as _;
use std::path::Path;
use std::sync::Arc;

use anyhow::{Context, Result, anyhow, bail};
use resvg::tiny_skia::{ColorU8, IntSize, Pixmap, Transform};
use resvg::usvg;
use serde::Deserialize;

pub(crate) const USAGE: &str = "cargo xtask store [<shots>]";

const ART: &str = "packaging/store";
const LISTINGS: &str = "fastlane/metadata/android";
/// The face of the words: the app's own.
const FONT: &str = "crates/app-theme/assets/fonts/Geist[wght].ttf";

/// A weight and letter spacing (em) the templates set words in.
struct Style {
    weight: u32,
    tracking: f32,
}

const HEADLINE: Style = Style {
    weight: 700,
    tracking: -0.045,
};
const TEXT: Style = Style {
    weight: 450,
    tracking: -0.015,
};

/// From one baseline of a headline to the next, in em.
const LEADING: f32 = 0.985;

/// How one of the carousels sets its words.
struct Format {
    /// Where the words start, in px: on a line of the template.
    left: f32,
    /// The room for a line of the headline, and the largest size it is set in.
    headline: (f32, f32),
    /// The same of the text under it.
    text: (f32, f32),
    /// The baseline of a two-line headline's last line (a tablet's headline has one line).
    baseline: Option<f32>,
    /// The logo's size.
    logo: (u32, u32),
    /// What stands on each slide, the front one last.
    slides: [&'static [Device]; SLIDES],
}

const SLIDES: usize = 5;

/// The storyboard: the inbox, a private message, a letter, the accounts, and every device at once.
const PHONE: Format = Format {
    left: 92.0,
    headline: (848.0, 132.0),
    text: (896.0, 44.0),
    baseline: Some(476.0),
    logo: (95, 96),
    slides: [
        &[Device::new(Kind::Phone, 1, 92, 692, 896)],
        &[Device::new(Kind::Phone, 2, 92, 692, 896)],
        &[Device::new(Kind::Phone, 3, 92, 692, 896)],
        &[Device::new(Kind::Phone, 4, 92, 692, 896)],
        &[
            Device::new(Kind::Desktop, 1, 92, 692, 1476),
            Device::new(Kind::Tablet, 2, 164, 1146, 1240),
            Device::new(Kind::Phone, 5, 584, 1350, 404),
        ],
    ],
};
const TABLET: Format = Format {
    left: 272.0,
    headline: (1220.0, 96.0),
    text: (1500.0, 39.0),
    baseline: None,
    logo: (142, 144),
    slides: [
        &[Device::new(Kind::Tablet, 1, 80, 276, 1760)],
        &[Device::new(Kind::Tablet, 2, 80, 276, 1760)],
        &[Device::new(Kind::Tablet, 3, 80, 276, 1760)],
        &[Device::new(Kind::Tablet, 4, 80, 276, 1760)],
        &[
            Device::new(Kind::Desktop, 1, 80, 276, 1400),
            Device::new(Kind::Tablet, 2, 690, 496, 1000),
            Device::new(Kind::Phone, 5, 1500, 606, 340),
        ],
    ],
};

/// A device on a slide: whose capture it shows, where its case stands and how wide the case is, in px.
struct Device {
    kind: Kind,
    shot: usize,
    left: u32,
    top: u32,
    width: u32,
}

impl Device {
    const fn new(kind: Kind, shot: usize, left: u32, top: u32, width: u32) -> Self {
        Self {
            kind,
            shot,
            left,
            top,
            width,
        }
    }

    /// The capture's name among the images of its language.
    fn shot(&self) -> String {
        format!("{}/{}", self.kind.name(), self.shot)
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Phone,
    Tablet,
    Desktop,
}

/// A device at the size its captures are made for; on a slide it is scaled by its width.
struct Case {
    width: u32,
    bezel: u32,
    /// Of the case's corners.
    radius: u32,
    /// The height of the status bar over the capture, which has none. A desktop's window fills its screen.
    status: u32,
    /// The size of a capture. A phone's and a tablet's fill the screen pixel for pixel; a desktop's has more pixels.
    capture: (u32, u32),
}

impl Kind {
    const fn name(self) -> &'static str {
        match self {
            Self::Phone => "phone",
            Self::Tablet => "tablet",
            Self::Desktop => "desktop",
        }
    }

    const fn case(self) -> Case {
        match self {
            Self::Phone => Case {
                width: 896,
                bezel: 18,
                radius: 92,
                status: 56,
                capture: (860, 1856),
            },
            Self::Tablet => Case {
                width: 1760,
                bezel: 20,
                radius: 54,
                status: 34,
                capture: (1720, 1042),
            },
            Self::Desktop => Case {
                width: 1476,
                bezel: 18,
                radius: 40,
                status: 0,
                capture: (2560, 1600),
            },
        }
    }
}

/// The words of a slide. A phone sets each line on its own, a tablet sets them as one.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Words {
    headline: String,
    text: String,
}

type Listing = [Words; SLIDES];

/// Images by the name a template gives them.
type Images = HashMap<String, Arc<Vec<u8>>>;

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
            .map(|(language, listing)| {
                let (art, root) = (&art, &root);
                scope.spawn(move || {
                    draw(art, root, language, listing, shots)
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
    listing: &Listing,
    shots: Option<&Path>,
) -> Result<()> {
    let images = root.join(LISTINGS).join(language).join("images");
    std::fs::create_dir_all(&images)?;
    // Play wants the icon as a 32-bit PNG and every other image without alpha.
    std::fs::write(images.join("icon.png"), &art.icon)?;
    std::fs::write(images.join("featureGraphic.png"), &art.banner)?;
    if let Some(shots) = shots {
        let captured = |device: &Device| capture(shots, device, language);
        let phone = art.slides(&art.phone, &PHONE, listing, captured)?;
        let tablet = art.slides(&art.tablet, &TABLET, listing, captured)?;
        replace(&images.join("phoneScreenshots"), &phone)?;
        // Play has a slot for each tablet size; git keeps equal files once.
        replace(&images.join("sevenInchScreenshots"), &tablet)?;
        replace(&images.join("tenInchScreenshots"), &tablet)?;
    }
    let mut out = std::io::stdout().lock();
    std::io::Write::write_fmt(&mut out, format_args!("drew {}\n", images.display()))?;
    Ok(())
}

/// Reads the capture `device` shows and checks its size.
fn capture(shots: &Path, device: &Device, language: &str) -> Result<Pixmap> {
    let path = shots
        .join(device.kind.name())
        .join(language)
        .join(format!("{}.png", device.shot));
    let png = std::fs::read(&path).with_context(|| format!("reading {}", path.display()))?;
    let capture =
        Pixmap::decode_png(&png).with_context(|| format!("decoding {}", path.display()))?;
    let (actual, wanted) = (
        (capture.width(), capture.height()),
        device.kind.case().capture,
    );
    if actual != wanted {
        bail!("{} is {actual:?}, not {wanted:?}", path.display());
    }
    Ok(capture)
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

/// The artwork and the words.
struct Art {
    icon: Vec<u8>,
    banner: Vec<u8>,
    logo: Pixmap,
    phone: String,
    tablet: String,
    listings: BTreeMap<String, Listing>,
    pen: Pen,
}

/// What draws an SVG: the font its words are set in.
struct Pen {
    fonts: Arc<usvg::fontdb::Database>,
}

impl Art {
    fn load(root: &Path) -> Result<Self> {
        let read = |name: &str| {
            let path = root.join(ART).join(name);
            std::fs::read(&path).with_context(|| format!("reading {}", path.display()))
        };
        let text = |name: &str| Ok::<_, anyhow::Error>(String::from_utf8(read(name)?)?);
        let drawings = ["logo.jpeg", "banner.jpeg"]
            .into_iter()
            .map(|name| Ok((name.to_owned(), Arc::new(read(name)?))))
            .collect::<Result<Images>>()?;
        let pen = Pen::load(root)?;
        let banner = pen.render(&text("feature.svg")?, &drawings)?;
        Ok(Self {
            icon: pen
                .render(&text("icon.svg")?, &Images::new())?
                .encode_png()?,
            banner: opaque_png(&reduced(&banner, 1024, 500)?)?,
            logo: pen.render(&text("logo.svg")?, &drawings)?,
            phone: text("phone.svg")?,
            tablet: text("tablet.svg")?,
            listings: serde_json::from_str(&text("listing.json")?).context("listing.json")?,
            pen,
        })
    }

    /// The slides of one carousel, as PNGs.
    fn slides(
        &self,
        template: &str,
        format: &Format,
        listing: &Listing,
        captured: impl Fn(&Device) -> Result<Pixmap>,
    ) -> Result<Vec<Vec<u8>>> {
        let sizes = self.sizes(format, listing)?;
        let (width, height) = format.logo;
        let logo = Arc::new(reduced(&self.logo, width, height)?.encode_png()?);
        let mut slides = Vec::new();
        for (words, devices) in listing.iter().zip(&format.slides) {
            let mut images = Images::from([("logo".to_owned(), Arc::clone(&logo))]);
            let mut drawn = PAINT.to_owned();
            for (n, device) in devices.iter().enumerate() {
                device.draw(n, &captured(device)?, &mut drawn, &mut images)?;
            }
            let slide = self.slide(template, format, words, sizes, drawn)?;
            slides.push(opaque_png(&self.pen.render(&slide, &images)?)?);
        }
        Ok(slides)
    }

    /// The sizes of the headlines and of the text under them, the same on every slide of a language: the widest line
    /// fills its room, and none is set larger than the format allows.
    fn sizes(&self, format: &Format, listing: &Listing) -> Result<(f32, f32)> {
        let (mut headline, mut text) = (0f32, 0f32);
        for words in listing {
            for line in format.lines(&words.headline) {
                headline = headline.max(self.pen.ink(&line, &HEADLINE)?.1);
            }
            for line in format.lines(&words.text) {
                text = text.max(self.pen.ink(&line, &TEXT)?.1);
            }
        }
        let fit = |(room, largest): (f32, f32), widest: f32| (room / widest).min(largest);
        Ok((fit(format.headline, headline), fit(format.text, text)))
    }

    /// `template` with its `words`, each line starting exactly on the format's left line, and its `devices`.
    fn slide(
        &self,
        template: &str,
        format: &Format,
        words: &Words,
        (headline, text): (f32, f32),
        devices: String,
    ) -> Result<String> {
        let mut fields = vec![
            ("headline_size".to_owned(), px(headline)),
            (
                "headline_tracking".to_owned(),
                px(headline * HEADLINE.tracking),
            ),
            ("text_size".to_owned(), px(text)),
            ("text_tracking".to_owned(), px(text * TEXT.tracking)),
            ("devices".to_owned(), devices),
        ];
        if let Some(baseline) = format.baseline {
            fields.push(("headline1_y".to_owned(), px(baseline - LEADING * headline)));
        }
        for (name, lines, style, size) in [
            ("headline", &words.headline, &HEADLINE, headline),
            ("text", &words.text, &TEXT, text),
        ] {
            for (line, n) in format.lines(lines).iter().zip(1..) {
                let left = format.left - self.pen.ink(line, style)?.0 * size;
                fields.push((format!("{name}{n}"), escaped(line)));
                fields.push((format!("{name}{n}_x"), px(left)));
            }
        }
        filled(template, &fields)
    }
}

impl Pen {
    fn load(root: &Path) -> Result<Self> {
        let font = std::fs::read(root.join(FONT)).with_context(|| format!("reading {FONT}"))?;
        let mut fonts = usvg::fontdb::Database::new();
        fonts.load_font_data(font);
        Ok(Self {
            fonts: Arc::new(fonts),
        })
    }

    /// Where the ink of `text` starts and how wide it is, in em.
    fn ink(&self, text: &str, style: &Style) -> Result<(f32, f32)> {
        const SIZE: f32 = 100.0;
        let svg = format!(
            r#"<svg xmlns="http://www.w3.org/2000/svg" width="9000" height="200"><text x="0" y="100" font-family="Geist" font-weight="{}" font-size="{SIZE}" letter-spacing="{}">{}</text></svg>"#,
            style.weight,
            SIZE * style.tracking,
            escaped(text),
        );
        let tree = self.tree(&svg, &Images::new())?;
        // The outlines' box, not the text's, which starts before the first glyph's stem.
        let outlines = tree.root().children().first().and_then(|node| match node {
            usvg::Node::Text(text) => text.flattened().abs_bounding_box(),
            _ => None,
        });
        let bounds =
            outlines.ok_or_else(|| anyhow!("no glyphs for {text:?}: is the font there?"))?;
        Ok((bounds.x() / SIZE, bounds.width() / SIZE))
    }

    fn tree(&self, svg: &str, images: &Images) -> Result<usvg::Tree> {
        let images = images.clone();
        let options = usvg::Options {
            fontdb: Arc::clone(&self.fonts),
            image_href_resolver: usvg::ImageHrefResolver {
                resolve_string: Box::new(move |href, _| {
                    let image = Arc::clone(images.get(href)?);
                    Some(if href.ends_with(".jpeg") {
                        usvg::ImageKind::JPEG(image)
                    } else {
                        usvg::ImageKind::PNG(image)
                    })
                }),
                ..usvg::ImageHrefResolver::default()
            },
            ..usvg::Options::default()
        };
        Ok(usvg::Tree::from_str(svg, &options)?)
    }

    /// `svg` drawn at its own size.
    fn render(&self, svg: &str, images: &Images) -> Result<Pixmap> {
        let tree = self.tree(svg, images)?;
        let size = tree.size().to_int_size();
        let mut pixmap =
            Pixmap::new(size.width(), size.height()).ok_or_else(|| anyhow!("an empty image"))?;
        resvg::render(&tree, Transform::identity(), &mut pixmap.as_mut());
        Ok(pixmap)
    }
}

impl Format {
    /// The lines `text` is set in: its own on a phone, one on a tablet.
    fn lines(&self, text: &str) -> Vec<String> {
        if self.baseline.is_some() {
            text.lines().map(str::to_owned).collect()
        } else {
            vec![text.replace('\n', " ")]
        }
    }
}

/// What the cases are painted with: matte black, lit from the upper left as the logo is, and a shadow that lifts a
/// device off the one behind it.
const PAINT: &str = r##"<defs>
    <linearGradient id="case" x1="0" y1="0" x2="1" y2="1"><stop stop-color="#242426"/><stop offset=".35" stop-color="#161617"/><stop offset="1" stop-color="#101011"/></linearGradient>
    <linearGradient id="edge" x1="0" y1="0" x2="1" y2="1"><stop stop-color="#77777c"/><stop offset=".25" stop-color="#48484b"/><stop offset=".6" stop-color="#2c2c2e"/><stop offset="1" stop-color="#3a3a3c"/></linearGradient>
    <filter id="shadow" x="-30%" y="-20%" width="160%" height="140%"><feGaussianBlur stdDeviation="26"/></filter>
  </defs>"##;

impl Device {
    /// Draws the device around `capture`, the `n`th on its slide from the back, and adds the capture to the slide's
    /// `images`, as large as the screen.
    fn draw(
        &self,
        n: usize,
        capture: &Pixmap,
        svg: &mut String,
        images: &mut Images,
    ) -> Result<()> {
        let case = self.kind.case();
        let scaled = |px: u32| (px * self.width + case.width / 2) / case.width;
        let (x, y, w, r) = (self.left, self.top, self.width, scaled(case.radius));
        let (bezel, status, lip) = (scaled(case.bezel), scaled(case.status), scaled(4).max(2));
        // The screen: the status bar, then the capture.
        let (sx, sy, sw) = (x + bezel, y + bezel, w - 2 * bezel);
        let shot = (case.capture.1 * sw + case.capture.0 / 2) / case.capture.0;
        let sh = status + shot;
        let h = sh + 2 * bezel;
        let name = self.shot();
        images.insert(
            name.clone(),
            Arc::new(reduced(capture, sw, shot)?.encode_png()?),
        );

        if n > 0 {
            write!(
                svg,
                r#"<rect x="{}" y="{}" width="{}" height="{}" rx="{r}" fill-opacity=".85" filter="url(#shadow)"/>"#,
                x - 14,
                y - 10,
                w + 28,
                h + 20,
            )?;
        }
        if self.kind == Kind::Phone {
            for (from, length) in [(298, 106), (452, 192)] {
                write!(
                    svg,
                    r##"<rect x="{}" y="{}" width="{}" height="{}" rx="{lip}" fill="#2c2c2e"/>"##,
                    x + w - lip,
                    y + scaled(from),
                    lip + scaled(5),
                    scaled(length),
                )?;
            }
        }
        write!(
            svg,
            r##"<rect x="{x}" y="{y}" width="{w}" height="{h}" rx="{r}" fill="url(#case)"/><rect x="{}" y="{}" width="{}" height="{}" rx="{}" fill="none" stroke="url(#edge)" stroke-width="2"/><rect x="{}" y="{}" width="{}" height="{}" rx="{}"/>"##,
            x + 1,
            y + 1,
            w - 2,
            h - 2,
            r - 1,
            sx - lip,
            sy - lip,
            sw + 2 * lip,
            sh + 2 * lip,
            r - bezel + lip,
        )?;
        // The app colours the status bar like the top of its screen.
        let top = capture.pixel(0, 0).ok_or_else(|| anyhow!("no pixels"))?;
        let chrome = format!("#{:02x}{:02x}{:02x}", top.red(), top.green(), top.blue());
        let ink = if top.green() < 128 {
            "#ffffff"
        } else {
            "#0e0e0e"
        };
        write!(
            svg,
            r#"<clipPath id="screen{n}"><rect x="{sx}" y="{sy}" width="{sw}" height="{sh}" rx="{}"/></clipPath><g clip-path="url(#screen{n})"><rect x="{sx}" y="{sy}" width="{sw}" height="{sh}" fill="{chrome}"/><image x="{sx}" y="{}" width="{sw}" height="{shot}" href="{name}"/></g>"#,
            r - bezel,
            sy + status,
        )?;
        if status > 0 {
            // On a grid of 24 units, the bar's height: the clock, Wi-Fi and a full battery.
            let unit = status as f32 / 24.0;
            write!(
                svg,
                r#"<g fill="{ink}" transform="translate({sx} {sy}) scale({unit})"><text x="30" y="16.6" font-family="Geist" font-weight="600" font-size="13">9:41</text><g transform="translate({} 0)"><path d="M-10 16.6l-7.6-8a11 11 0 0 1 15.2 0z"/><rect y="7.4" width="18" height="9.4" rx="2.6"/><rect x="18.8" y="10.4" width="1.4" height="3.4" rx=".7"/></g></g>"#,
                sw as f32 / unit - 50.0,
            )?;
        }
        if self.kind == Kind::Phone {
            write!(
                svg,
                r##"<circle cx="{}" cy="{}" r="{}" stroke="#1c1c1e" stroke-width="2"/>"##,
                sx + sw / 2,
                sy + status / 2,
                scaled(12),
            )?;
        }
        Ok(())
    }
}

/// `image` at `width` by `height`, if it is not that large already. Each pixel is the average of those it covers, in
/// linear light: no line of a screen is dropped, and light text on a dark screen keeps its weight.
fn reduced(image: &Pixmap, width: u32, height: u32) -> Result<Pixmap> {
    if (image.width(), image.height()) == (width, height) {
        return Ok(image.clone());
    }
    let light: Vec<f32> = (0..=255)
        .map(|value| {
            let value = value as f32 / 255.0;
            if value <= 0.04045 {
                value / 12.92
            } else {
                ((value + 0.055) / 1.055).powf(2.4)
            }
        })
        .collect();
    let value = |light: f32| {
        let value = if light <= 0.003_130_8 {
            light * 12.92
        } else {
            1.055 * light.powf(1.0 / 2.4) - 0.055
        };
        (value * 255.0).round() as u8
    };
    // Light times alpha, and alpha.
    let pixels: Vec<[f32; 4]> = image
        .pixels()
        .iter()
        .map(|pixel| {
            let (alpha, pixel) = (f32::from(pixel.alpha()) / 255.0, pixel.demultiply());
            let [r, g, b] = [pixel.red(), pixel.green(), pixel.blue()]
                .map(|value| light[usize::from(value)] * alpha);
            [r, g, b, alpha]
        })
        .collect();
    let side = narrowed(&pixels, image.width() as usize, width as usize);
    let data = narrowed(&side, image.height() as usize, height as usize)
        .into_iter()
        .flat_map(|[r, g, b, alpha]| {
            let [r, g, b] = [r, g, b].map(|sum| value(sum / alpha.max(f32::EPSILON)));
            let alpha = (alpha * 255.0).round() as u8;
            let pixel = ColorU8::from_rgba(r, g, b, alpha).premultiply();
            [pixel.red(), pixel.green(), pixel.blue(), pixel.alpha()]
        })
        .collect();
    let size = IntSize::from_wh(width, height).ok_or_else(|| anyhow!("an empty image"))?;
    Pixmap::from_vec(data, size).ok_or_else(|| anyhow!("not {width}x{height} pixels"))
}

/// An image whose rows are `width` pixels long, with rows of `to` pixels and turned on its side, so that narrowing it
/// twice gives a smaller image the right way up.
fn narrowed(image: &[[f32; 4]], width: usize, to: usize) -> Vec<[f32; 4]> {
    let height = image.len() / width;
    let step = width as f32 / to as f32;
    let mut narrow = vec![[0.0; 4]; to * height];
    for (y, row) in image.chunks_exact(width).enumerate() {
        for x in 0..to {
            let (from, until) = (x as f32 * step, (x + 1) as f32 * step);
            let covered = row.iter().enumerate().skip(from as usize);
            let mut sum = [0f32; 4];
            for (at, pixel) in covered.take_while(|(at, _)| (*at as f32) < until) {
                let share = until.min(at as f32 + 1.0) - from.max(at as f32);
                for (sum, value) in sum.iter_mut().zip(pixel) {
                    *sum += share * value;
                }
            }
            narrow[x * height + y] = sum.map(|sum| sum / step);
        }
    }
    narrow
}

/// `pixmap`, which is opaque, as an 8-bit RGB PNG: with the row filter that makes it smallest, since there are many of
/// them in the repository.
fn opaque_png(pixmap: &Pixmap) -> Result<Vec<u8>> {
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

/// `template` with each `{{name}}` replaced; one left over is an error.
fn filled(template: &str, fields: &[(String, String)]) -> Result<String> {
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

    /// A phone's listing page shows a slide at about a third of its size, a tablet's at about half.
    #[test]
    fn the_words_are_two_lines_and_large_enough_to_read() {
        let art = art();
        for (language, listing) in &art.listings {
            for words in listing {
                for text in [&words.headline, &words.text] {
                    assert_eq!(text.lines().count(), 2, "{language}: {text:?}");
                }
            }
            for (format, headline, text) in [(&PHONE, 96.0, 40.0), (&TABLET, 80.0, 36.0)] {
                let sizes = art.sizes(format, listing).unwrap();
                assert!(
                    sizes.0 >= headline && sizes.1 >= text,
                    "{language}: {sizes:?} on a {} px wide headline",
                    format.headline.0
                );
            }
        }
    }

    /// A line starts where its first stem does: the headline stands on the construction line.
    #[test]
    fn ink_starts_at_the_first_stem() {
        let art = art();
        let (bare, width) = art.pen.ink("E", &HEADLINE).unwrap();
        assert!(bare > 0.02, "{bare}: the side bearing of an E is missing");
        assert!(width < 0.7, "{width}");
        assert!(art.pen.ink(" ", &HEADLINE).is_err());
    }

    #[test]
    fn every_template_fills_in_and_parses() {
        let art = art();
        for (template, format) in [(&art.phone, &PHONE), (&art.tablet, &TABLET)] {
            for listing in art.listings.values() {
                let sizes = art.sizes(format, listing).unwrap();
                for words in listing {
                    let slide = art
                        .slide(template, format, words, sizes, String::new())
                        .unwrap();
                    art.pen.tree(&slide, &Images::new()).unwrap();
                }
            }
        }
        assert!(filled("{{size}} {{x}}", &[("size".to_owned(), px(1.0))]).is_err());
    }

    /// The captures land pixel for pixel on the slides that show one: they are as large as the screen they fill.
    #[test]
    fn a_capture_is_as_large_as_its_screen() {
        for kind in [Kind::Phone, Kind::Tablet] {
            let case = kind.case();
            assert_eq!(case.capture.0, case.width - 2 * case.bezel);
        }
        for (format, kind) in [(&PHONE, Kind::Phone), (&TABLET, Kind::Tablet)] {
            for devices in &format.slides[..SLIDES - 1] {
                assert!(matches!(devices, [device]
                    if device.kind == kind && device.width == kind.case().width));
            }
        }
    }

    /// Every capture a slide shows is one the workflow takes, in the size it takes it.
    #[test]
    fn the_workflow_takes_captures_of_these_sizes() {
        let workflow = std::fs::read_to_string(
            crate::workspace_root()
                .unwrap()
                .join(".github/workflows/store-screenshots.yml"),
        )
        .unwrap();
        for kind in [Kind::Phone, Kind::Tablet] {
            let (width, height) = kind.case().capture;
            let (_, device) = workflow
                .split_once(&format!("device: {}", kind.name()))
                .unwrap();
            let (_, window) = device.split_once("window: ").unwrap();
            assert!(window.starts_with(&format!("{width}x{height} ")));
        }
        let (width, height) = Kind::Desktop.case().capture;
        let script = std::fs::read_to_string(
            crate::workspace_root()
                .unwrap()
                .join("scripts/desktop-store-shots.sh"),
        )
        .unwrap();
        assert!(script.contains(&format!("windowsize --sync {width} {height}")));
    }

    /// An average of light, not of the numbers that encode it: half white and half black is #bcbcbc.
    #[test]
    fn a_smaller_image_keeps_its_light() {
        let board = [[255, 255, 255, 255], [0, 0, 0, 255]].concat();
        let size = IntSize::from_wh(4, 2).unwrap();
        let image = Pixmap::from_vec(board.repeat(4), size).unwrap();
        let small = reduced(&image, 2, 1).unwrap();
        assert_eq!(small.data(), [188, 188, 188, 255].repeat(2));
        // Nothing to do, nothing done.
        assert_eq!(reduced(&image, 4, 2).unwrap(), image);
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
}
