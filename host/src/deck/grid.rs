//! Page geometry is measured in cells. Slot zero is at the top left and
//! every row starts at a multiple of the column count. Wide buttons occupy
//! consecutive cells in their own row. There are no placeholder buttons.

use super::book::{Button, Page, Refused, COLUMNS, ROWS};
use super::source::Form;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Grid {
    pub columns: usize,
    pub rows: usize,
}

impl Grid {
    pub const DEFAULT: Self = Self {
        columns: COLUMNS,
        rows: ROWS,
    };
    pub const MAX: usize = 6;

    pub fn valid(self) -> bool {
        (1..=Self::MAX).contains(&self.columns)
            && (1..=Self::MAX).contains(&self.rows)
            && self.columns * self.rows <= COLUMNS * ROWS
    }

    pub fn cells(self) -> usize {
        if self.valid() {
            self.columns * self.rows
        } else {
            0
        }
    }

    /// Treat the gaps left by wide controls in a sequential layout as
    /// deliberate when first pinning a page.
    pub fn sequential(widths: impl Iterator<Item = usize>) -> impl Iterator<Item = usize> {
        let mut next = 0;
        widths.map(move |width| {
            let left = COLUMNS - next % COLUMNS;
            if width > left {
                next += left;
            }
            let at = next;
            next += width;
            at
        })
    }

    /// The same choices appear in the editor on both devices. A page with
    /// six volume sliders may need two columns of cells per slider.
    pub fn fitting(widths: &[(usize, Option<usize>)]) -> Vec<Self> {
        let mut sizes: Vec<_> = (1..=Self::MAX)
            .flat_map(|columns| (1..=Self::MAX).map(move |rows| Self { columns, rows }))
            .filter(|g| g.arrange(widths).is_some())
            .collect();
        sizes.sort_by_key(|g| std::cmp::Reverse(g.cells()));
        sizes
    }

    pub fn mask(self, slot: usize, width: usize) -> Option<u16> {
        if slot >= self.cells()
            || !(1..=self.columns).contains(&width)
            || slot % self.columns + width > self.columns
        {
            return None;
        }
        Some(((1 << width) - 1) << slot)
    }

    /// Only an explicit change of grid size can move other buttons. Keep
    /// previous coordinates where possible, trying another packing only if
    /// they block a later wide control. At most 2^12 occupancy masks.
    pub fn arrange(self, items: &[(usize, Option<usize>)]) -> Option<Vec<usize>> {
        self.fill(items, 0)
    }

    /// The occupied mask represents pins that cannot move. In particular
    /// an old editor can add several unpinned controls in any order.
    fn fill(self, items: &[(usize, Option<usize>)], occupied: u16) -> Option<Vec<usize>> {
        if !self.valid()
            || items.len() > self.cells()
            || items
                .iter()
                .any(|&(width, _)| !(1..=self.columns).contains(&width))
            || items.iter().map(|item| item.0).sum::<usize>() + occupied.count_ones() as usize
                > self.cells()
        {
            return None;
        }
        let mut failed = [false; 1 << (COLUMNS * ROWS)];
        let mut out = vec![0; items.len()];
        self.fit(items, &mut out, occupied, &mut failed)
            .then_some(out)
    }

    fn fit(
        self,
        items: &[(usize, Option<usize>)],
        out: &mut [usize],
        used: u16,
        failed: &mut [bool],
    ) -> bool {
        let Some((&(width, preferred), rest)) = items.split_first() else {
            return true;
        };
        if failed[used as usize] {
            return false;
        }
        for at in preferred.into_iter().chain(0..self.cells()) {
            let Some(bits) = self.mask(at, width) else {
                continue;
            };
            if bits & used == 0 && self.fit(rest, &mut out[1..], used | bits, failed) {
                out[0] = at;
                return true;
            }
        }
        failed[used as usize] = true;
        false
    }

    pub fn convert(self, to: Self, slot: usize) -> Option<usize> {
        if slot >= self.cells() || !to.valid() || slot % self.columns >= to.columns {
            return None;
        }
        let pos = slot / self.columns * to.columns + slot % self.columns;
        (pos < to.cells()).then_some(pos)
    }
}

impl Page {
    /// Upgrade a page an older host edited. It can have added a button
    /// with no slot or moved one from a grid of another size. Preserve every
    /// valid pin and fill holes for the others, never lose the page.
    pub(super) fn restore_grid(&mut self) {
        let Some(grid) = self.grid.filter(|g| g.valid()) else {
            return self.unpin();
        };
        let mut used = 0;
        for button in &mut self.buttons {
            let bits = button
                .slot
                .and_then(|slot| grid.mask(slot, Form::of(&button.what).width()));
            if let Some(bits) = bits.filter(|bits| used & bits == 0) {
                used |= bits;
            } else {
                button.slot = None;
            }
        }
        let missing: Vec<_> = self
            .buttons
            .iter()
            .filter(|b| b.slot.is_none())
            .map(|b| (Form::of(&b.what).width(), None))
            .collect();
        if !missing.is_empty() {
            let Some(slots) = grid.fill(&missing, used) else {
                return self.unpin();
            };
            let empty = self.buttons.iter_mut().filter(|b| b.slot.is_none());
            for (button, slot) in empty.zip(slots) {
                button.slot = Some(slot);
            }
        }
        self.buttons.sort_by_key(|b| b.slot);
    }

    fn unpin(&mut self) {
        self.grid = None;
        for button in &mut self.buttons {
            button.slot = None;
        }
    }

    pub(super) fn set_grid(&mut self, grid: Option<Grid>) -> Result<(), Refused> {
        if self.grid == grid {
            return Ok(());
        }
        let Some(grid) = grid else {
            self.unpin();
            return Ok(());
        };
        let old = self.grid.unwrap_or(Grid::DEFAULT);
        let widths = self.buttons.iter().map(|b| Form::of(&b.what).width());
        let sequential = Grid::sequential(widths.clone());
        let mut order: Vec<_> = widths
            .zip(sequential)
            .enumerate()
            .map(|(index, (width, at))| {
                let slot = old
                    .convert(grid, self.buttons[index].slot.unwrap_or(at))
                    .filter(|&pos| grid.mask(pos, width).is_some());
                (index, (width, slot))
            })
            .collect();
        // An item whose row disappears must not take a surviving pin first.
        order.sort_by_key(|(_, (_, slot))| slot.is_none());
        let items: Vec<_> = order.iter().map(|&(_, item)| item).collect();
        let slots = grid.arrange(&items).ok_or(Refused::NoRoom)?;
        for ((index, _), slot) in order.into_iter().zip(slots) {
            self.buttons[index].slot = Some(slot);
        }
        self.buttons.sort_by_key(|b| b.slot);
        self.grid = Some(grid);
        Ok(())
    }

    /// Ordinary adds (including from older devices) take the first free
    /// run of cells. A requested pin is exact or the edit is refused.
    pub(super) fn insert_fixed(&mut self, mut button: Button, grid: Grid) -> Result<(), Refused> {
        let occupied = self
            .buttons
            .iter()
            .try_fold(0, |used, b| {
                Some(used | grid.mask(b.slot?, Form::of(&b.what).width())?)
            })
            .ok_or(Refused::NoRoom)?;
        let available = |&at: &usize| {
            grid.mask(at, Form::of(&button.what).width())
                .is_some_and(|bits| bits & occupied == 0)
        };
        let slot = match button.slot {
            Some(at) if available(&at) => at,
            Some(_) => return Err(Refused::NoRoom),
            None => (0..grid.cells()).find(available).ok_or(Refused::NoRoom)?,
        };
        button.slot = Some(slot);
        self.buttons.insert(
            self.buttons.partition_point(|b| b.slot < button.slot),
            button,
        );
        Ok(())
    }
}
