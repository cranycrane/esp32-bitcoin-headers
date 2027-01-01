//! What the display shows. Draws to any black-and-white target of 128 x 64
//! pixels and knows nothing about the hardware.
use embedded_graphics::{
    draw_target::DrawTarget,
    geometry::{OriginDimensions, Point, Size},
    mono_font::{
        ascii::{FONT_6X10, FONT_9X18_BOLD},
        MonoTextStyle,
    },
    pixelcolor::BinaryColor,
    text::{Alignment, Baseline, Text, TextStyleBuilder},
    Drawable, Pixel,
};

const WIDTH: i32 = 128;
/// Seconds before the page changes.
const PAGE_SECONDS: u32 = 8;
const HALVING_INTERVAL: u32 = 210_000;
const RETARGET_INTERVAL: u32 = 2016;
const BLOCK_SECONDS: u32 = 600;
/// With fewer blocks, the estimate of the difficulty change is mostly noise.
const MIN_BLOCKS_FOR_ESTIMATE: u32 = 72;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum State {
    /// Looking for Wi-Fi.
    Wifi,
    /// Connecting to nodes and catching up.
    Syncing,
    /// Connected to a node and up to date.
    Live,
    /// No node could be used.
    Offline,
}

#[derive(Clone, Copy, Debug)]
pub struct View {
    pub state: State,
    /// Zero until the chain is loaded.
    pub height: u32,
    pub tip_time: u32,
    /// Time of the first block of the current difficulty epoch.
    pub epoch_start: u32,
    /// Dollars and crowns for one bitcoin, if recent.
    pub price: Option<(u32, u32)>,
    /// A block has just arrived, so show it and nothing else.
    pub new_block: bool,
}

/// Draws the whole screen. `now` is Unix time, `uptime` seconds since start.
pub fn draw<D>(target: &mut D, view: &View, now: Option<u32>, uptime: u32) -> Result<(), D::Error>
where
    D: DrawTarget<Color = BinaryColor> + OriginDimensions,
{
    let small = MonoTextStyle::new(&FONT_6X10, BinaryColor::On);
    let mut line = |text: &str, x, y, alignment| {
        let style = TextStyleBuilder::new()
            .alignment(alignment)
            .baseline(Baseline::Top)
            .build();
        Text::with_text_style(text, Point::new(x, y), small, style)
            .draw(target)
            .map(|_| ())
    };

    let page = uptime / PAGE_SECONDS;
    if let (Some((usd, czk)), true, false) = (view.price, page % 2 == 1, view.new_block) {
        line("BITCOIN", 0, 0, Alignment::Left)?;
        line("USD", WIDTH - 1, 0, Alignment::Right)?;
        line(
            &format!("{} CZK", thousands(czk)),
            WIDTH / 2,
            54,
            Alignment::Center,
        )?;
        // A million dollars has room only without separators.
        let usd = if usd < 1_000_000 {
            thousands(usd)
        } else {
            usd.to_string()
        };
        return large(target, &usd, uptime);
    }

    line("BLOCK", 0, 0, Alignment::Left)?;
    let status = match view.state {
        State::Wifi => "Wi-Fi...".to_string(),
        State::Syncing => "syncing...".to_string(),
        State::Offline => "offline".to_string(),
        State::Live => now
            .map(|now| age(now.saturating_sub(view.tip_time)))
            .unwrap_or_default(),
    };
    line(&status, WIDTH - 1, 0, Alignment::Right)?;
    if view.height == 0 {
        return Ok(());
    }

    let bottom = if page / 2 % 2 == 0 {
        halving(view.height)
    } else {
        difficulty(view)
    };
    line(&bottom, WIDTH / 2, 54, Alignment::Center)?;
    large(target, &view.height.to_string(), uptime)
}

/// Draws the big number in the middle.
fn large<D>(target: &mut D, digits: &str, uptime: u32) -> Result<(), D::Error>
where
    D: DrawTarget<Color = BinaryColor> + OriginDimensions,
{
    let width = digits.len() as i32 * FONT_9X18_BOLD.character_size.width as i32;
    // An OLED wears out where it shines, so the big number moves a little every minute.
    const SHIFTS: [i32; 8] = [0, 1, 2, 1, 0, -1, -2, -1];
    let free = WIDTH / 2 - width;
    let shift = SHIFTS[(uptime / 60) as usize % SHIFTS.len()];
    let x = (free / 2 + shift).clamp(0, free.max(0));
    Text::with_baseline(
        digits,
        Point::new(x, 7),
        MonoTextStyle::new(&FONT_9X18_BOLD, BinaryColor::On),
        Baseline::Top,
    )
    .draw(&mut Doubled(target))?;
    Ok(())
}

fn age(seconds: u32) -> String {
    match seconds / 60 {
        0 => "just now".to_string(),
        m @ 1..=119 => format!("{m} min ago"),
        m => format!("{} h ago", m / 60),
    }
}

fn halving(height: u32) -> String {
    format!(
        "halving in {}",
        thousands(HALVING_INTERVAL - height % HALVING_INTERVAL)
    )
}

/// Blocks until the next difficulty change and its estimate from the epoch so far.
fn difficulty(view: &View) -> String {
    let mined = view.height % RETARGET_INTERVAL;
    let left = RETARGET_INTERVAL - mined;
    let elapsed = view.tip_time.saturating_sub(view.epoch_start) as i64;
    if mined < MIN_BLOCKS_FOR_ESTIMATE || elapsed == 0 {
        return format!("difficulty in {}", thousands(left));
    }
    // In tenths of a percent; the rules allow a factor of 4 either way.
    let expected = mined as i64 * BLOCK_SECONDS as i64;
    let change = (expected * 1000 / elapsed - 1000).clamp(-750, 3000);
    let sign = if change < 0 { '-' } else { '+' };
    format!(
        "diff {sign}{}.{}% in {left}",
        change.abs() / 10,
        change.abs() % 10
    )
}

fn thousands(n: u32) -> String {
    match n {
        0..=999 => n.to_string(),
        1000..=999_999 => format!("{},{:03}", n / 1000, n % 1000),
        _ => format!("{},{:03},{:03}", n / 1_000_000, n / 1000 % 1000, n % 1000),
    }
}

/// Draws everything twice as large.
struct Doubled<'a, D>(&'a mut D);

impl<D: DrawTarget + OriginDimensions> DrawTarget for Doubled<'_, D> {
    type Color = D::Color;
    type Error = D::Error;

    fn draw_iter<I>(&mut self, pixels: I) -> Result<(), Self::Error>
    where
        I: IntoIterator<Item = Pixel<Self::Color>>,
    {
        self.0
            .draw_iter(pixels.into_iter().flat_map(|Pixel(p, color)| {
                [(0, 0), (1, 0), (0, 1), (1, 1)]
                    .map(|(dx, dy)| Pixel(Point::new(2 * p.x + dx, 2 * p.y + dy), color))
            }))
    }
}

impl<D: OriginDimensions> OriginDimensions for Doubled<'_, D> {
    fn size(&self) -> Size {
        self.0.size() / 2
    }
}
