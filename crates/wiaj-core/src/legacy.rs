//! Pure splitter for legacy Minecraft `§`-formatted strings.
//!
//! Splits a legacy string into styled text runs (`0-9a-f` colors, `k l m n o` formats, `r` reset)
//! so the plugin layer can construct structured `TextComponent` trees without relying on raw `§`
//! rendering.

/// One contiguous run of text sharing the same legacy color and formatting flags.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LegacyRun {
    /// Text content of this run (always non-empty when produced by [`legacy_runs`]).
    pub text: String,
    /// Lowercase hex color code (`'0'..='9'` or `'a'..='f'`), if active.
    pub color: Option<char>,
    /// `§l` bold formatting active.
    pub bold: bool,
    /// `§o` italic formatting active.
    pub italic: bool,
    /// `§n` underlined formatting active.
    pub underlined: bool,
    /// `§m` strikethrough formatting active.
    pub strikethrough: bool,
    /// `§k` obfuscated formatting active.
    pub obfuscated: bool,
}

#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
struct StyleState {
    color: Option<char>,
    bold: bool,
    italic: bool,
    underlined: bool,
    strikethrough: bool,
    obfuscated: bool,
}

impl StyleState {
    fn reset(&mut self) {
        *self = Self::default();
    }

    fn set_color(&mut self, color: char) {
        self.reset();
        self.color = Some(color);
    }

    fn into_run(self, text: String) -> LegacyRun {
        LegacyRun {
            text,
            color: self.color,
            bold: self.bold,
            italic: self.italic,
            underlined: self.underlined,
            strikethrough: self.strikethrough,
            obfuscated: self.obfuscated,
        }
    }
}

/// Splits a legacy `§`-coded string into styled [`LegacyRun`] segments.
///
/// Rules:
/// - `§0`–`§9`, `§a`–`§f` (case-insensitive) set the color (stored lowercase) and reset all
///   formatting flags, matching vanilla Minecraft legacy formatting.
/// - `§k` (obfuscated), `§l` (bold), `§m` (strikethrough), `§n` (underlined), `§o` (italic)
///   enable the corresponding flag without clearing the active color.
/// - `§r` resets both color and all formatting flags.
/// - Unknown codes (e.g. `§z`) and a trailing `§` are preserved literally in the text.
/// - Consecutive codes without intervening text never emit empty runs; an empty input returns an
///   empty `Vec`.
#[must_use]
pub fn legacy_runs(input: &str) -> Vec<LegacyRun> {
    let mut runs = Vec::new();
    let mut style = StyleState::default();
    let mut buf = String::new();
    let mut chars = input.chars().peekable();

    while let Some(ch) = chars.next() {
        if ch == '§' {
            match chars.peek().copied() {
                Some(code) => {
                    let lower = code.to_ascii_lowercase();
                    match lower {
                        '0'..='9' | 'a'..='f' => {
                            let _ = chars.next();
                            if !buf.is_empty() {
                                runs.push(style.into_run(std::mem::take(&mut buf)));
                            }
                            style.set_color(lower);
                        }
                        'k' | 'l' | 'm' | 'n' | 'o' => {
                            let _ = chars.next();
                            if !buf.is_empty() {
                                runs.push(style.into_run(std::mem::take(&mut buf)));
                            }
                            match lower {
                                'k' => style.obfuscated = true,
                                'l' => style.bold = true,
                                'm' => style.strikethrough = true,
                                'n' => style.underlined = true,
                                'o' => style.italic = true,
                                _ => {}
                            }
                        }
                        'r' => {
                            let _ = chars.next();
                            if !buf.is_empty() {
                                runs.push(style.into_run(std::mem::take(&mut buf)));
                            }
                            style.reset();
                        }
                        '§' => {
                            // Keep this literal `§` and let the next iteration inspect the second `§`.
                            buf.push('§');
                        }
                        _ => {
                            // Unknown code is preserved literally.
                            let _ = chars.next();
                            buf.push('§');
                            buf.push(code);
                        }
                    }
                }
                None => {
                    // Trailing `§` is preserved literally.
                    buf.push('§');
                }
            }
        } else {
            buf.push(ch);
        }
    }

    if !buf.is_empty() {
        runs.push(style.into_run(buf));
    }

    runs
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plain(text: &str) -> LegacyRun {
        LegacyRun {
            text: text.to_owned(),
            color: None,
            bold: false,
            italic: false,
            underlined: false,
            strikethrough: false,
            obfuscated: false,
        }
    }

    #[test]
    fn empty_string_produces_no_runs() {
        assert_eq!(legacy_runs(""), Vec::<LegacyRun>::new());
    }

    #[test]
    fn plain_text_produces_single_unstyled_run() {
        assert_eq!(legacy_runs("Hello, world!"), vec![plain("Hello, world!")]);
    }

    #[test]
    fn leading_color_code_produces_single_colored_run() {
        assert_eq!(
            legacy_runs("§cPlayers only."),
            vec![LegacyRun {
                color: Some('c'),
                ..plain("Players only.")
            }]
        );
    }

    #[test]
    fn consecutive_codes_collapse_without_empty_runs() {
        assert_eq!(
            legacy_runs("§a§c§l§oBoldItalicRed"),
            vec![LegacyRun {
                color: Some('c'),
                bold: true,
                italic: true,
                ..plain("BoldItalicRed")
            }]
        );
    }

    #[test]
    fn color_code_resets_previous_formatting_flags() {
        assert_eq!(
            legacy_runs("§c§l§nBoldRed§eYellowPlain"),
            vec![
                LegacyRun {
                    color: Some('c'),
                    bold: true,
                    underlined: true,
                    ..plain("BoldRed")
                },
                LegacyRun {
                    color: Some('e'),
                    ..plain("YellowPlain")
                },
            ]
        );
    }

    #[test]
    fn reset_code_clears_color_and_formats() {
        assert_eq!(
            legacy_runs("§6§l§m§kGold§rPlain"),
            vec![
                LegacyRun {
                    color: Some('6'),
                    bold: true,
                    strikethrough: true,
                    obfuscated: true,
                    ..plain("Gold")
                },
                plain("Plain"),
            ]
        );
    }

    #[test]
    fn trailing_section_sign_is_kept_literally() {
        assert_eq!(
            legacy_runs("§aDone§"),
            vec![LegacyRun {
                color: Some('a'),
                ..plain("Done§")
            }]
        );
        assert_eq!(legacy_runs("§"), vec![plain("§")]);
    }

    #[test]
    fn unknown_codes_are_kept_literally() {
        assert_eq!(
            legacy_runs("§zKeep §aGreen§xLit"),
            vec![
                plain("§zKeep "),
                LegacyRun {
                    color: Some('a'),
                    ..plain("Green§xLit")
                },
            ]
        );
    }

    #[test]
    fn double_section_sign_followed_by_valid_code() {
        assert_eq!(
            legacy_runs("§§aHi"),
            vec![
                plain("§"),
                LegacyRun {
                    color: Some('a'),
                    ..plain("Hi")
                },
            ]
        );
    }

    #[test]
    fn uppercase_codes_are_normalized() {
        assert_eq!(
            legacy_runs("§F§LWhiteBold§RNormal"),
            vec![
                LegacyRun {
                    color: Some('f'),
                    bold: true,
                    ..plain("WhiteBold")
                },
                plain("Normal"),
            ]
        );
    }
}
