//! Gap-based ordering shared by play-queue and playlist items: positions are whole multiples
//! of [`gap`], an insert takes the midpoint between its neighbours, and when a gap is used up
//! the whole list is renumbered first.

use bigdecimal::{BigDecimal, RoundingMode, Zero};
use ister_db::rows::{PlayQueueItem, PlaylistItem};
use uuid::Uuid;

use crate::{Result, invalid};

/// The scale of the position columns, `numeric(20, 10)`.
const POSITION_SCALE: i64 = 10;

pub trait Positioned {
    fn id(&self) -> Uuid;
    fn position(&self) -> &BigDecimal;
    fn set_position(&mut self, position: BigDecimal);
}

impl Positioned for PlayQueueItem {
    fn id(&self) -> Uuid {
        self.id
    }
    fn position(&self) -> &BigDecimal {
        &self.position
    }
    fn set_position(&mut self, position: BigDecimal) {
        self.position = position;
    }
}

impl Positioned for PlaylistItem {
    fn id(&self) -> Uuid {
        self.id
    }
    fn position(&self) -> &BigDecimal {
        &self.position
    }
    fn set_position(&mut self, position: BigDecimal) {
        self.position = position;
    }
}

/// The distance between two items that nothing was put between yet.
pub fn gap() -> BigDecimal {
    BigDecimal::from(1000)
}

/// The position after `previous`, or the first one.
pub fn next_position(previous: Option<&BigDecimal>) -> BigDecimal {
    match previous {
        None => gap(),
        Some(previous) => previous + gap(),
    }
}

/// The highest position in the list.
pub fn max_position<T: Positioned>(items: &[T]) -> Option<BigDecimal> {
    items.iter().map(Positioned::position).max().cloned()
}

fn half(value: BigDecimal) -> BigDecimal {
    (value / BigDecimal::from(2)).with_scale_round(POSITION_SCALE, RoundingMode::HalfUp)
}

/// The position that puts an item directly after `after` (at the front without one), not
/// counting the item that is being moved. `None` when the gap between the neighbours is used
/// up and the list needs a [`rebalance`] first.
pub fn target_position<T: Positioned>(
    items: &[T],
    after: Option<Uuid>,
    moving: Option<Uuid>,
) -> Result<Option<BigDecimal>> {
    let mut others: Vec<&T> = items.iter().filter(|item| Some(item.id()) != moving).collect();
    others.sort_by(|a, b| a.position().cmp(b.position()));
    let Some(first) = others.first() else { return Ok(Some(gap())) };
    let Some(after) = after else {
        let first = first.position();
        let candidate = half(first.clone());
        return Ok((candidate > BigDecimal::zero() && &candidate < first).then_some(candidate));
    };
    let Some(index) = others.iter().position(|item| item.id() == after) else {
        return Err(invalid("After-item not in queue"));
    };
    let previous = others[index].position();
    let Some(next) = others.get(index + 1).map(|item| item.position()) else {
        return Ok(Some(previous + gap()));
    };
    let candidate = half(previous + next);
    Ok((&candidate > previous && &candidate < next).then_some(candidate))
}

/// Renumbers all items, in their order, back to whole multiples of the gap.
pub fn rebalance<T: Positioned>(items: &mut [T]) {
    let mut order: Vec<usize> = (0..items.len()).collect();
    order.sort_by(|&a, &b| items[a].position().cmp(items[b].position()));
    let mut position: Option<BigDecimal> = None;
    for index in order {
        let next = next_position(position.as_ref());
        items[index].set_position(next.clone());
        position = Some(next);
    }
}

/// Puts the items in the order of their positions; equal positions keep their order.
pub fn sort<T: Positioned>(items: &mut [T]) {
    items.sort_by(|a, b| a.position().cmp(b.position()));
}
