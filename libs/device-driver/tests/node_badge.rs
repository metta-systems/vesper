//! Host tests of the node a `badged by node;` key carries.

#[cfg(test)]
mod tests {
    use vesper_device_driver::NodeBadge;

    #[test]
    fn a_node_round_trips_through_its_badge() {
        let badge = NodeBadge::badge(Some(0x1234));
        assert_eq!(badge, (1 << 63) | 0x1234);
        assert_eq!(NodeBadge::offset(badge), Some(0x1234));
    }

    #[test]
    fn a_client_without_a_node_still_has_a_badge_and_names_nothing() {
        let badge = NodeBadge::badge(None);
        assert_ne!(badge, 0, "zero would be an unbadged key");
        assert_eq!(NodeBadge::offset(badge), None);
    }

    #[test]
    fn other_badges_are_not_node_badges() {
        // Zero is an unbadged key; an area base (0x3a00_0000 and up) has no
        // bit 63.
        assert_eq!(NodeBadge::offset(0), None);
        assert_eq!(NodeBadge::offset(0x3a00_1000), None);
    }
}
