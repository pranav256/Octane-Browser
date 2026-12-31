#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Activity {
    Foreground,
    Loading,
    Background,
}

pub fn activity(active: bool, loading: bool) -> Activity {
    if active {
        Activity::Foreground
    } else if loading {
        Activity::Loading
    } else {
        Activity::Background
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_finished_inactive_pages_are_background() {
        assert_eq!(activity(true, true), Activity::Foreground);
        assert_eq!(activity(true, false), Activity::Foreground);
        assert_eq!(activity(false, true), Activity::Loading);
        assert_eq!(activity(false, false), Activity::Background);
    }
}
