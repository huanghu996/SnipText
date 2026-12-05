//! Lightweight logical-pixel layout helpers for Win32 forms.
//!
//! Replaces raw `[x, y, w, h]` magic coordinates with composable vertical
//! columns and horizontal rows so adding or resizing a control only requires
//! touching that row instead of recalculating every coordinate below it.

pub(super) struct Column {
    x: i32,
    y: i32,
    width: i32,
}

impl Column {
    pub(super) fn new(x: i32, y: i32, width: i32) -> Self {
        Self { x, y, width }
    }

    /// Full-width rectangle at the current vertical cursor, advancing by `height + gap`.
    pub(super) fn full(&mut self, height: i32, gap: i32) -> [i32; 4] {
        let rect = [self.x, self.y, self.width, height];
        self.y += height + gap;
        rect
    }

    /// Indented full-width rectangle (e.g. a hint line under a checkbox).
    pub(super) fn indented(&mut self, indent: i32, height: i32, gap: i32) -> [i32; 4] {
        let rect = [self.x + indent, self.y, self.width - indent, height];
        self.y += height + gap;
        rect
    }

    /// Horizontal row starting at the current vertical cursor, advancing by `height + gap`.
    pub(super) fn row(&mut self, height: i32, gap: i32) -> Row {
        let row = Row {
            x: self.x,
            y: self.y,
            right: self.x + self.width,
            height,
        };
        self.y += height + gap;
        row
    }

    /// Returns a fixed-column grid of rectangles and advances past the last row.
    pub(super) fn grid(
        &mut self,
        cols: usize,
        col_stride: i32,
        row_stride: i32,
        item_w: i32,
        item_h: i32,
        count: usize,
    ) -> Vec<[i32; 4]> {
        let mut rects = Vec::with_capacity(count);
        for i in 0..count {
            rects.push([
                self.x + (i % cols) as i32 * col_stride,
                self.y + (i / cols) as i32 * row_stride,
                item_w,
                item_h,
            ]);
        }
        if count > 0 {
            let rows = count.div_ceil(cols) as i32;
            self.y += (rows - 1) * row_stride + item_h;
        }
        rects
    }
}

pub(super) struct Row {
    x: i32,
    y: i32,
    right: i32,
    height: i32,
}

impl Row {
    /// Takes a slice of `width` from the left and advances by `width + gap`.
    pub(super) fn take(&mut self, width: i32, gap: i32) -> [i32; 4] {
        let rect = [self.x, self.y, width, self.height];
        self.x += width + gap;
        rect
    }

    /// Takes a slice with a custom vertical offset and height (e.g. aligning a label with a combo).
    pub(super) fn take_with(&mut self, dy: i32, width: i32, height: i32, gap: i32) -> [i32; 4] {
        let rect = [self.x, self.y + dy, width, height];
        self.x += width + gap;
        rect
    }

    /// Takes all remaining horizontal space in the row with a custom vertical offset and height.
    pub(super) fn rest_with(&mut self, dy: i32, height: i32) -> [i32; 4] {
        let width = (self.right - self.x).max(0);
        let rect = [self.x, self.y + dy, width, height];
        self.x = self.right;
        rect
    }

    /// Takes a slice anchored to the right edge of the row.
    pub(super) fn right_with(&mut self, dy: i32, width: i32, height: i32) -> [i32; 4] {
        let rect = [self.right - width, self.y + dy, width, height];
        self.right -= width;
        rect
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn column_stacks_full_and_indented_items() {
        let mut col = Column::new(208, 80, 460);
        assert_eq!(col.full(26, 8), [208, 80, 460, 26]);
        assert_eq!(col.indented(22, 22, 10), [230, 114, 438, 22]);
        assert_eq!(col.full(30, 0), [208, 146, 460, 30]);
    }

    #[test]
    fn row_slices_left_right_and_rest() {
        let mut col = Column::new(208, 100, 460);
        let mut row = col.row(30, 12);
        assert_eq!(row.take(130, 10), [208, 100, 130, 30]);
        assert_eq!(row.take_with(4, 100, 22, 10), [348, 104, 100, 22]);
        assert_eq!(row.rest_with(0, 30), [458, 100, 210, 30]);
        assert_eq!(col.full(20, 0), [208, 142, 460, 20]);
    }

    #[test]
    fn grid_lays_out_five_toolbar_items() {
        let mut col = Column::new(208, 321, 460);
        let rects = col.grid(3, 154, 34, 150, 28, 5);
        assert_eq!(rects.len(), 5);
        assert_eq!(rects[0], [208, 321, 150, 28]);
        assert_eq!(rects[2], [516, 321, 150, 28]);
        assert_eq!(rects[3], [208, 355, 150, 28]);
        assert_eq!(rects[4], [362, 355, 150, 28]);
    }
}
