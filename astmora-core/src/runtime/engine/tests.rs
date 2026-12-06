    use super::*;
    use super::helpers::*;

    #[test]
    fn fork_fanout_stagger_delay_spaces_slots_and_caps_total() {
        assert_eq!(
            fork_fanout_stagger_delay_for_step(0, DEFAULT_FORK_FANOUT_STAGGER_MS),
            Duration::ZERO
        );
        assert_eq!(
            fork_fanout_stagger_delay_for_step(1, DEFAULT_FORK_FANOUT_STAGGER_MS),
            Duration::from_millis(350)
        );
        assert_eq!(
            fork_fanout_stagger_delay_for_step(2, DEFAULT_FORK_FANOUT_STAGGER_MS),
            Duration::from_millis(700)
        );
        assert_eq!(
            fork_fanout_stagger_delay_for_step(3, DEFAULT_FORK_FANOUT_STAGGER_MS),
            Duration::from_millis(1050)
        );
        assert_eq!(
            fork_fanout_stagger_delay_for_step(10, DEFAULT_FORK_FANOUT_STAGGER_MS),
            Duration::from_millis(2000)
        );
        assert_eq!(fork_fanout_stagger_delay_for_step(2, 0), Duration::ZERO);
    }
