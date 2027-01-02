// SPDX-License-Identifier: Apache-2.0

//! How a key chord is written: with the symbols of the Mac keyboard on a Mac,
//! and with the names of the keys elsewhere.

/// Text with the chord of Control and `$key` in it, such as `⌃K` or `Ctrl+K`.
macro_rules! ctrl {
    ($key:literal) => {
        crate::shortcuts::ctrl!("", $key, "")
    };
    ($before:literal, $key:literal, $after:literal) => {
        if cfg!(target_os = "macos") {
            concat!($before, "⌃", $key, $after)
        } else {
            concat!($before, "Ctrl+", $key, $after)
        }
    };
}
pub(crate) use ctrl;

#[cfg(test)]
mod tests {
    #[test]
    fn a_chord_reads_as_the_system_writes_it() {
        // Act
        let hint = ctrl!("press ", "K", " now");

        // Assert
        if cfg!(target_os = "macos") {
            assert_eq!(hint, "press ⌃K now");
        } else {
            assert_eq!(hint, "press Ctrl+K now");
        }
    }
}
