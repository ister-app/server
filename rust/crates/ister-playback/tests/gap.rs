use ister_playback::gap::{self, Positioned};
use sqlx::types::BigDecimal;
use uuid::Uuid;

#[derive(Debug, Clone)]
struct Item {
    id: Uuid,
    position: BigDecimal,
}

impl Positioned for Item {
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

fn decimal(text: &str) -> BigDecimal {
    text.parse().unwrap()
}

fn items(positions: &[&str]) -> Vec<Item> {
    positions.iter().map(|position| Item { id: Uuid::new_v4(), position: decimal(position) }).collect()
}

#[test]
fn the_first_position_is_the_gap_and_the_next_one_a_gap_further() {
    assert_eq!(gap::gap(), decimal("1000"));
    assert_eq!(gap::next_position(None), decimal("1000"));
    assert_eq!(gap::next_position(Some(&decimal("3000"))), decimal("4000"));
    assert_eq!(gap::next_position(Some(&decimal("1500.5"))), decimal("2500.5"));
}

#[test]
fn the_highest_position_is_found_whatever_the_order() {
    assert_eq!(gap::max_position(&items(&[])), None);
    assert_eq!(gap::max_position(&items(&["2000", "3000", "1000"])), Some(decimal("3000")));
}

#[test]
fn an_empty_list_starts_at_the_gap() {
    let none: Vec<Item> = Vec::new();
    assert_eq!(gap::target_position(&none, None, None).unwrap(), Some(decimal("1000")));
    // The only item, being moved, has no neighbours either.
    let one = items(&["5000"]);
    assert_eq!(gap::target_position(&one, None, Some(one[0].id)).unwrap(), Some(decimal("1000")));
}

#[test]
fn between_two_items_is_their_midpoint() {
    let list = items(&["1000", "2000", "3000"]);
    assert_eq!(gap::target_position(&list, Some(list[0].id), None).unwrap(), Some(decimal("1500")));
    // The item that moves does not count as a neighbour.
    assert_eq!(gap::target_position(&list, Some(list[0].id), Some(list[1].id)).unwrap(), Some(decimal("2000")));
    // Neither does the order the list happens to be in.
    let shuffled = vec![list[2].clone(), list[0].clone(), list[1].clone()];
    assert_eq!(gap::target_position(&shuffled, Some(list[1].id), None).unwrap(), Some(decimal("2500")));
}

#[test]
fn the_front_is_half_the_first_position() {
    let list = items(&["1000", "2000"]);
    assert_eq!(gap::target_position(&list, None, None).unwrap(), Some(decimal("500")));
    assert_eq!(gap::target_position(&list, None, Some(list[0].id)).unwrap(), Some(decimal("1000")));
}

#[test]
fn after_the_last_item_is_a_gap_further() {
    let list = items(&["1000", "2500"]);
    assert_eq!(gap::target_position(&list, Some(list[1].id), None).unwrap(), Some(decimal("3500")));
    assert_eq!(gap::target_position(&list, Some(list[0].id), Some(list[1].id)).unwrap(), Some(decimal("2000")));
}

#[test]
fn a_gap_that_is_used_up_gives_no_position() {
    // The columns keep ten decimals: nothing fits between these two.
    let list = items(&["1000.0000000001", "1000.0000000002"]);
    assert_eq!(gap::target_position(&list, Some(list[0].id), None).unwrap(), None);
    let equal = items(&["1000", "1000"]);
    assert_eq!(gap::target_position(&equal, Some(equal[0].id), None).unwrap(), None);
    // Half of the smallest position rounds up to that position itself.
    let front = items(&["0.0000000001"]);
    assert_eq!(gap::target_position(&front, None, None).unwrap(), None);
    // One step more room is enough.
    let room = items(&["1000.0000000001", "1000.0000000003"]);
    assert_eq!(gap::target_position(&room, Some(room[0].id), None).unwrap(), Some(decimal("1000.0000000002")));
}

#[test]
fn a_midpoint_is_rounded_half_up_to_ten_decimals() {
    let list = items(&["0.0000000001", "0.0000000004"]);
    assert_eq!(gap::target_position(&list, Some(list[0].id), None).unwrap(), Some(decimal("0.0000000003")));
}

#[test]
fn rebalancing_renumbers_to_multiples_of_the_gap_in_the_order_of_the_positions() {
    let mut list = items(&["1000.0000000002", "0.5", "1000.0000000001", "7"]);
    let ids: Vec<Uuid> = list.iter().map(|item| item.id).collect();

    gap::rebalance(&mut list);

    // The list keeps its own order; only the positions change.
    assert_eq!(list.iter().map(|item| item.id).collect::<Vec<_>>(), ids);
    let positions: Vec<BigDecimal> = list.iter().map(|item| item.position.clone()).collect();
    assert_eq!(positions, vec![decimal("4000"), decimal("1000"), decimal("3000"), decimal("2000")]);

    gap::sort(&mut list);
    assert_eq!(list.iter().map(|item| item.id).collect::<Vec<_>>(), vec![ids[1], ids[3], ids[2], ids[0]]);
    // After it there is room again.
    assert_eq!(gap::target_position(&list, Some(ids[2]), None).unwrap(), Some(decimal("3500")));
}

#[test]
fn an_unknown_after_item_is_refused() {
    let list = items(&["1000", "2000"]);
    let unknown = gap::target_position(&list, Some(Uuid::new_v4()), None);
    assert!(matches!(unknown, Err(ister_playback::Error::InvalidArgument(ref message)) if message == "After-item not in queue"));
    // The item that moves cannot be the one it is put after.
    let itself = gap::target_position(&list, Some(list[0].id), Some(list[0].id));
    assert!(matches!(itself, Err(ister_playback::Error::InvalidArgument(_))));
}
