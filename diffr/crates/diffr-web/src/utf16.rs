//! web-tree-sitter counts positions in UTF-16 code units; diffr-core slices
//! text by UTF-8 bytes. [`to_utf8`] turns one side's tree from the first
//! into the second as it enters, so the engine never sees UTF-16.
use anyhow::{anyhow, bail};
use diffr_core::parse::tree::ParsedSide;

/// The UTF-8 byte offset of each UTF-16 index of a text.
struct Offsets<'a> {
    /// `None` for ASCII text, whose indices are its bytes.
    bytes: Option<Vec<u32>>,
    /// The text's length in UTF-16 code units.
    len: usize,
    path: &'a str,
}

impl<'a> Offsets<'a> {
    fn of(text: &str, path: &'a str) -> Self {
        if text.is_ascii() {
            return Self {
                bytes: None,
                len: text.len(),
                path,
            };
        }
        let mut bytes = Vec::with_capacity(text.len() + 1);
        // A browser's text is far under 4 GiB, so every offset fits a u32.
        let mut byte = 0u32;
        for c in text.chars() {
            // A surrogate pair's second index falls inside its character.
            bytes.extend(std::iter::repeat_n(byte, c.len_utf16()));
            byte += c.len_utf8() as u32;
        }
        bytes.push(byte);
        Self {
            len: bytes.len() - 1,
            bytes: Some(bytes),
            path,
        }
    }

    /// The byte at UTF-16 `index`. Past the end, the tree does not match
    /// the text: an error, not a panic, so the instance stays usable.
    fn at(&self, index: usize) -> anyhow::Result<usize> {
        let byte = match &self.bytes {
            None => (index <= self.len).then_some(index),
            Some(bytes) => bytes.get(index).map(|&byte| byte as usize),
        };
        byte.ok_or_else(|| {
            anyhow!(
                "web-tree-sitter position {index} is past the end of {}'s text ({} UTF-16 units)",
                self.path,
                self.len
            )
        })
    }

    /// A UTF-16 `column` ending at `index`, as bytes from its line's start.
    fn column(&self, index: usize, column: usize) -> anyhow::Result<usize> {
        let Some(start) = index.checked_sub(column) else {
            bail!(
                "web-tree-sitter column {column} at position {index} is before the start of {}'s text",
                self.path
            );
        };
        Ok(self.at(index)? - self.at(start)?)
    }

    fn place(
        &self,
        start: &mut usize,
        end: &mut usize,
        start_col: &mut usize,
        end_col: &mut usize,
    ) -> anyhow::Result<()> {
        *start_col = self.column(*start, *start_col)?;
        *end_col = self.column(*end, *end_col)?;
        *start = self.at(*start)?;
        *end = self.at(*end)?;
        Ok(())
    }

    fn convert(&self, side: &mut ParsedSide) -> anyhow::Result<()> {
        for node in &mut side.tree.nodes {
            self.place(
                &mut node.start_byte,
                &mut node.end_byte,
                &mut node.start_col,
                &mut node.end_col,
            )?;
        }
        for capture in &mut side.highlights {
            capture.start_byte = self.at(capture.start_byte)?;
            capture.end_byte = self.at(capture.end_byte)?;
        }
        for capture in side.fold_matches.iter_mut().flat_map(|m| &mut m.captures) {
            self.place(
                &mut capture.start_byte,
                &mut capture.end_byte,
                &mut capture.start_col,
                &mut capture.end_col,
            )?;
        }
        for subtree in &mut side.subtrees {
            self.convert(&mut subtree.side)?;
        }
        Ok(())
    }
}

/// Converts `side`, parsed from `path`'s `text` by web-tree-sitter, to
/// UTF-8 bytes. A position outside the text is an error.
pub(crate) fn to_utf8(side: &mut ParsedSide, text: &str, path: &str) -> anyhow::Result<()> {
    Offsets::of(text, path).convert(side)
}
