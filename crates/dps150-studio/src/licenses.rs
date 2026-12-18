// SPDX-License-Identifier: GPL-3.0-only
//! The license texts shipped inside the program: its own, the fonts', and
//! those of the Rust libraries it is built from.

use std::sync::OnceLock;

const PARTS: [(&str, &str); 4] = [
    (
        "DPS150 Studio, GNU General Public License version 3",
        include_str!("../../../LICENSE"),
    ),
    (
        "IBM Plex fonts, SIL Open Font License 1.1",
        include_str!("../assets/fonts/LICENSE-IBM-Plex.txt"),
    ),
    (
        "Noto Sans CJK font (© 2014-2021 Adobe), SIL Open Font License 1.1",
        include_str!("../assets/fonts/LICENSE-Noto-CJK.txt"),
    ),
    (
        "Rust libraries",
        include_str!("../licenses/rust-libraries.txt"),
    ),
];

/// All of it, line by line.
pub fn lines() -> &'static [&'static str] {
    static TEXT: OnceLock<String> = OnceLock::new();
    static LINES: OnceLock<Vec<&'static str>> = OnceLock::new();
    LINES.get_or_init(|| {
        let text = TEXT.get_or_init(|| {
            let mut t = String::new();
            for (title, body) in PARTS {
                t.push_str(&"=".repeat(80));
                t.push('\n');
                t.push_str(title);
                t.push('\n');
                t.push_str(&"=".repeat(80));
                t.push_str("\n\n");
                t.push_str(&body.replace('\t', "    ").replace('\r', ""));
                t.push_str("\n\n");
            }
            t
        });
        text.lines().collect()
    })
}
