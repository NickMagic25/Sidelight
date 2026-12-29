//! A six-digit code typed into slots: the Apple ID sign-in's code, and the one an Apple TV shows when pairing.
use iced::Alignment::Center;
use iced::widget::{Space, column, container, row, stack, text, text_input};
use iced::{Color, Element, Fill, Padding, padding};

use crate::appearance::{INTER_SEMIBOLD, Look, left_to_right};

pub const DIGITS: usize = 6;

/// A number for a pairing box's next try, never given twice: a closed box's late answer isn't the next box's.
pub fn next_attempt() -> u32 {
    static LAST: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    LAST.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1
}

/// The code: six digits, each over its own short line, a dash after the third, no box. The line under the next one
/// to fill in is the accent, with the caret over it. A field with every colour see-through lies over them, so
/// typing, pasting and deleting work as in any field. Return sends `submit` once six digits are in.
pub fn view<'a, M: Clone + 'a>(
    look: Look,
    code: &str,
    id: &'static str,
    typed: impl Fn(String) -> M + 'a,
    submit: Option<M>,
) -> Element<'a, M> {
    const SLOT: f32 = 30.0;
    const HIGH: f32 = 38.0;
    let digits: Vec<char> = code.chars().collect();
    let next = digits.len();
    let bar = |w: f32, h: f32, color: Color| {
        container(Space::new().width(w).height(h)).style(move |_| container::Style {
            background: Some(color.into()),
            border: iced::border::rounded(1.0),
            ..container::Style::default()
        })
    };
    let mut slots = row![]
        .spacing(10)
        .align_y(iced::alignment::Vertical::Bottom);
    for i in 0..DIGITS {
        if i == 3 {
            slots = slots.push(
                container(bar(12.0, 2.0, look.dim)).padding(Padding::from([0, 2]).bottom(20)),
            );
        }
        let on = i == next;
        let mark: Element<'a, M> = match digits.get(i) {
            Some(d) => text(d.to_string())
                .size(SLOT)
                .font(INTER_SEMIBOLD)
                .line_height(1.0)
                .into(),
            None if on => bar(2.0, 28.0, look.accent).into(),
            None => Space::new().into(),
        };
        slots = slots.push(column![
            container(mark)
                .width(SLOT)
                .height(HIGH)
                .padding(padding::bottom(7))
                .align_x(Center)
                .align_bottom(HIGH),
            bar(SLOT, 2.0, if on { look.accent } else { look.dash }),
        ]);
    }
    let input = field(code, id, typed, submit);
    // Six slots and the dash, with the gaps between them; a code reads from the left in every language.
    let wide = DIGITS as f32 * SLOT + 16.0 + DIGITS as f32 * 10.0;
    container(left_to_right(stack![
        slots,
        container(input).width(wide).center_y(HIGH + 2.0)
    ]))
    .center_x(Fill)
    .into()
}

/// A code to be typed on a phone.
pub fn shown<'a, M: 'a>(code: &str) -> Element<'a, M> {
    let mut digits = row![].spacing(10);
    for (i, digit) in code.chars().enumerate() {
        if i == 3 {
            digits = digits.push(Space::new().width(12));
        }
        let digit = text(digit.to_string()).size(34).font(INTER_SEMIBOLD);
        digits = digits.push(digit.line_height(1.0).width(28).align_x(Center));
    }
    container(left_to_right(digits)).center_x(Fill).into()
}

/// The see-through field over the slots.
pub fn field<'a, M: Clone + 'a, R: iced::advanced::text::Renderer>(
    code: &str,
    id: &'static str,
    typed: impl Fn(String) -> M + 'a,
    submit: Option<M>,
) -> text_input::TextInput<'a, M, iced::Theme, R> {
    text_input("", code)
        .id(id)
        .on_input(typed)
        .size(30)
        .padding(0)
        .style(|_, _| text_input::Style {
            background: Color::TRANSPARENT.into(),
            border: iced::Border::default(),
            icon: Color::TRANSPARENT,
            placeholder: Color::TRANSPARENT,
            value: Color::TRANSPARENT,
            selection: Color::TRANSPARENT,
        })
        .on_submit_maybe(submit.filter(|_| code.len() == DIGITS))
}

/// What is kept of what is typed or pasted: digits only, at most six.
pub fn digits(input: &str) -> String {
    input
        .chars()
        .filter(char::is_ascii_digit)
        .take(DIGITS)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::digits;

    #[test]
    fn keeps_six_digits() {
        assert_eq!(digits("123456"), "123456");
    }

    #[test]
    fn drops_spaces_and_dashes() {
        assert_eq!(digits("123 456"), "123456");
        assert_eq!(digits("123-456"), "123456");
    }

    #[test]
    fn caps_at_six() {
        assert_eq!(digits("1234567"), "123456");
    }

    #[test]
    fn drops_letters() {
        assert_eq!(digits("12a3"), "123");
    }
}
