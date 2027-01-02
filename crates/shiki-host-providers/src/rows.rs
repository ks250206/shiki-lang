//! Rows of typed cells: the result of a query, or a list of tuples.
use crate::op::{Cell, Reply, Text};

/// Decoded rows. Every text lies in one buffer.
#[derive(Default)]
pub struct Rows {
    pub cells: Vec<Cell>,
    pub count: usize,
    data: Vec<u8>,
}
// SAFETY: the texts of `cells` point into `data`, which moves with them.
unsafe impl Send for Rows {}

impl Rows {
    /// Room for a few short rows, so that a small result does not grow its
    /// buffers several times.
    #[cfg(feature = "sql")]
    pub fn with_width(width: usize) -> Self {
        Self {
            cells: Vec::with_capacity(8 * width),
            count: 0,
            data: Vec::with_capacity(512),
        }
    }
    pub fn cell(kind: u32, number: i64, real: f64) -> Cell {
        Cell {
            kind,
            reserved: 0,
            number,
            real,
            text: Text {
                data: std::ptr::null(),
                len: 0,
            },
        }
    }
    /// The offset of the text, until `seal` turns it into an address.
    pub fn text(&mut self, kind: u32, text: &[u8]) -> Cell {
        let mut cell = Self::cell(kind, self.data.len() as i64, 0.0);
        cell.text.len = text.len() as u64;
        self.data.extend_from_slice(text);
        cell
    }
    pub fn push(&mut self, row: impl IntoIterator<Item = Cell>) {
        self.cells.extend(row);
        self.count += 1;
    }
    /// The buffer no longer grows.
    pub fn seal(mut self) -> Reply {
        for cell in &mut self.cells {
            if matches!(cell.kind, Cell::TEXT | Cell::BYTES) {
                cell.text.data = self.data[cell.number as usize..].as_ptr();
            }
        }
        Reply::rows(self)
    }
}
