//! Polling intervals and timeout bounds for following orders sent to helpers.

/// Timeouts and poll thresholds used when the parent tracks a command sent to a helper.
pub struct OrderFollowing;

impl OrderFollowing {
    pub const POLL_SECONDS: i64 = 1;
    pub const GIVE_UP_AFTER_SECONDS: i64 = 30 * 60;
    pub const LOST_CONTACT_AFTER_POLLS: i64 = 300;

    pub const HELPER_IMAGE_PULL_SECONDS: i64 = 900;
    pub const HELPER_START_SECONDS: i64 = 60 + 3;
    pub const HELPER_TRIES: i64 = 2;
    pub const LONGEST_CREATE_SECONDS: i64 =
        Self::HELPER_IMAGE_PULL_SECONDS + Self::HELPER_TRIES * Self::HELPER_START_SECONDS + 60;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parent_follows_create_longer_than_helper_can_take() {
        assert!(OrderFollowing::GIVE_UP_AFTER_SECONDS > OrderFollowing::LONGEST_CREATE_SECONDS);
    }

    #[test]
    fn helper_gets_two_tries_of_at_least_a_minute_each() {
        assert_eq!(OrderFollowing::HELPER_TRIES, 2);
        assert!(OrderFollowing::HELPER_START_SECONDS >= 60);
    }

    #[test]
    fn contact_is_lost_only_after_five_minutes_of_silence() {
        assert!(OrderFollowing::LOST_CONTACT_AFTER_POLLS * OrderFollowing::POLL_SECONDS >= 5 * 60);
    }
}
