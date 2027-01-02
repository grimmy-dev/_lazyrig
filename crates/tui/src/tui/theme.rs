//! The colors of the screen: `nightfox-dim`.

use std::env;

use ratatui::style::{Color, Modifier, Style};

/// How many colors the terminal has.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Depth {
    /// The user wants none: <https://no-color.org>.
    None,
    Indexed,
    Full,
}

impl Depth {
    pub(super) fn of_terminal() -> Self {
        let is_set = |name| env::var_os(name).is_some_and(|value| !value.is_empty());
        let depth = env::var("COLORTERM").unwrap_or_default();
        if is_set("NO_COLOR") {
            Self::None
        } else if ["truecolor", "24bit"].contains(&depth.to_ascii_lowercase().as_str()) {
            Self::Full
        } else {
            Self::Indexed
        }
    }

    fn color(self, rgb: u32) -> Color {
        match self {
            Self::None => Color::Reset,
            Self::Indexed => Color::Indexed(nearest(rgb)),
            Self::Full => Color::from_u32(rgb),
        }
    }
}

/// Where the cursor of the terminal gets its color from.
pub(super) const PRIMARY: u32 = 0x80_9f_cb;

/// One color, one meaning.
pub(super) struct Theme {
    /// Under all of it.
    pub(super) ground: Color,
    /// Under the last line.
    pub(super) raised: Color,
    /// Under a message of the user, and under a question.
    pub(super) surface: Color,
    /// Under a line that came in, and under one that went out.
    pub(super) added_ground: Color,
    pub(super) removed_ground: Color,
    /// The rules.
    pub(super) line: Color,
    /// From what matters most to what can be skipped.
    pub(super) bright: Color,
    pub(super) text: Color,
    pub(super) muted: Color,
    pub(super) faint: Color,
    /// Where the user is, a key, work that runs.
    pub(super) primary: Color,
    /// A key in a faint text.
    pub(super) soft: Color,
    /// The row that `⏎` takes.
    pub(super) marked: Color,
    /// Work in the background.
    pub(super) cyan: Color,
    /// The same, in a line that is read seldom.
    pub(super) dim_cyan: Color,
    /// Added, succeeded.
    pub(super) green: Color,
    /// Waits for the user, or a warning.
    pub(super) yellow: Color,
    /// Failed, removed.
    pub(super) red: Color,
    /// The dot of work that is done.
    pub(super) done: Color,
}

impl Theme {
    /// `is_done_green` says whether work that is done has a green dot, or a quiet one.
    pub(super) fn new(depth: Depth, is_done_green: bool) -> Self {
        let color = |rgb| depth.color(rgb);
        Self {
            ground: color(0x10_16_1e),
            raised: color(0x14_1d_27),
            surface: color(0x19_23_31),
            added_ground: color(0x15_25_1f),
            removed_ground: color(0x28_1a_23),
            line: color(0x33_46_5f),
            bright: color(0xd0_d0_d1),
            text: color(0xb4_b5_b6),
            muted: color(0x99_9a_9b),
            faint: color(0x74_85_9b),
            primary: color(PRIMARY),
            soft: color(0x6a_89_b5),
            marked: color(0x25_33_47),
            cyan: color(0x6b_bb_bc),
            dim_cyan: color(0x4a_99_9b),
            green: color(0x7d_a4_90),
            yellow: color(0xc5_b1_79),
            red: color(0xd0_80_95),
            done: color(if is_done_green {
                0x7d_a4_90
            } else {
                0x99_9a_9b
            }),
        }
    }

    /// A tab that is open.
    pub(super) fn tab(&self) -> Style {
        let style = Style::new().add_modifier(Modifier::BOLD);
        if self.ground == Color::Reset {
            // With no color it still looks like one.
            return style.add_modifier(Modifier::REVERSED);
        }
        style.fg(self.ground).bg(self.primary)
    }
}

/// The closest of the fixed 256 colors. The first 16 are left out, because each terminal has its own.
fn nearest(rgb: u32) -> u8 {
    let [_, want @ ..] = rgb.to_be_bytes();
    let far = |index: &u8| {
        let has = match index - 16 {
            cube @ 0..216 => {
                let level = |step: u8| if step == 0 { 0 } else { 55 + 40 * step };
                [cube / 36, cube / 6 % 6, cube % 6].map(level)
            }
            grey => [8 + 10 * (grey - 216); 3],
        };
        let apart = |(a, b): (u8, u8)| u32::from(a.abs_diff(b)).pow(2);
        want.into_iter().zip(has).map(apart).sum::<u32>()
    };
    (16..=255).min_by_key(far).unwrap_or(16)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_color_has_a_close_one_of_256() {
        assert_eq!(nearest(0xff_00_00), 196);
        assert_eq!(nearest(0x80_80_80), 244);
        assert_eq!(nearest(0x00_00_00), 16);
    }
}
