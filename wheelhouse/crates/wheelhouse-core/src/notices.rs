//! What Wheelhouse has to tell the person (docs/design/notices.md): one store,
//! behind the sidebar footer's count, its list, the pop-up and the failure
//! that takes over.
//!
//! The host passes the time in with each call and says where a notice is from;
//! what it passes as `place` comes back untouched, for going there. A frame
//! says when it next needs building, so nothing polls.
use std::fmt::Write;

/// How long a pop-up stays before it goes into the count.
pub const POP_US: u64 = 7_000_000;
/// How long it takes to go.
pub const SHRINK_US: u64 = 220_000;
/// How long a fleet is gone before the window says so: a launch, or a
/// connection that comes straight back, says nothing.
pub const GRACE_US: u64 = 5_000_000;

/// One moment on two clocks: a monotonic one for what is timed, and the
/// person's own, in seconds since 1970 where they are, for what is said.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Time {
    pub us: u64,
    pub local_s: i64,
}

/// A notice as the host gives it.
#[derive(Clone, Copy, Debug, Default)]
pub struct Post<'a> {
    pub text: &'a str,
    /// What it is from, as the list names it.
    pub from: &'a str,
    /// The window it is about, or 0.
    pub window: u64,
    /// Where going there goes, or empty.
    pub place: &'a [u8],
    /// It answers what the person just did, so it pops up.
    pub just_done: bool,
}

#[derive(Clone, Debug)]
pub struct Notice {
    pub id: u64,
    pub text: String,
    pub from: String,
    pub window: u64,
    pub place: Vec<u8>,
    at: Time,
    held: Option<Held>,
}

/// What keeps a notice whose source reports it for as long as it is so.
#[derive(Clone, Debug)]
struct Held {
    source: String,
    reported: bool,
    /// Read, and still so: not said again until it has gone and come back.
    dismissed: bool,
}

/// A fleet the Dashboard reads. The only failure that takes over: without it
/// what the window shows is out of date.
#[derive(Clone, Debug)]
pub struct Fleet {
    key: String,
    pub name: String,
    pub why: String,
    /// It has been connected, so what shows is from then.
    had: bool,
    /// It no longer lets this machine in, and says so.
    out: bool,
    lost: Option<Time>,
}

#[derive(Clone, Copy, Debug)]
struct Pop {
    id: u64,
    window: u64,
    until_us: u64,
}

/// What the windows show now.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Shown {
    pub count: usize,
    pub failing: bool,
    /// The notice that pops up, or 0, and the window it is about.
    pub popup: u64,
    pub popup_window: u64,
    /// How far it has gone into the count, 0 to 1.
    pub shrunk: f32,
    /// When to build a frame next, or 0.
    pub due_us: u64,
}

#[derive(Debug, Default)]
pub struct Notices {
    /// Oldest first.
    notices: Vec<Notice>,
    fleets: Vec<Fleet>,
    last_id: u64,
    pop: Option<Pop>,
    failure: String,
    /// What `failure` was written for: how many fleets are said to be gone,
    /// and the day. None once one of them has changed.
    said: Option<(usize, i64)>,
}

impl Notices {
    /// Adds a notice, or says again one that reads the same. Returns its ID.
    pub fn post(&mut self, post: Post, now: Time) -> u64 {
        let same = self.notices.iter().position(|n| n.held.is_none() && n.is(&post));
        let notice = match same {
            Some(i) => Notice { at: now, ..self.notices.remove(i) },
            None => self.make(post, now, None),
        };
        let id = notice.id;
        self.notices.push(notice);
        if post.just_done {
            self.pop = Some(Pop { id, window: post.window, until_us: now.us + POP_US });
        }
        id
    }

    /// Everything `source` has to say for now: what it no longer says goes.
    /// Allocates nothing when it says what it said before.
    pub fn hold(&mut self, source: &str, posts: &[Post], now: Time) {
        for post in posts {
            let known = self.notices.iter_mut().find(|n| n.held.as_ref().is_some_and(|h| h.source == source) && n.is(post));
            match known.and_then(|n| n.held.as_mut()) {
                Some(held) => held.reported = true,
                None => {
                    let notice = self.make(*post, now, Some(Held { source: source.into(), reported: true, dismissed: false }));
                    self.notices.push(notice);
                }
            }
        }
        self.notices.retain_mut(|n| match &mut n.held {
            Some(held) if held.source == source => std::mem::take(&mut held.reported),
            _ => true,
        });
    }

    pub fn dismiss(&mut self, id: u64) {
        self.notices.retain_mut(|n| match &mut n.held {
            _ if n.id != id => true,
            Some(held) => {
                held.dismissed = true;
                true
            }
            None => false,
        });
    }

    /// How a fleet stands. `why` is what its connection says while it is down.
    pub fn fleet(&mut self, key: &str, name: &str, why: &str, connected: bool, now: Time) {
        let i = self.fleets.iter().position(|f| f.key == key).unwrap_or_else(|| {
            let (key, name, why) = (key.into(), String::new(), String::new());
            self.fleets.push(Fleet { key, name, why, had: false, out: false, lost: None });
            self.fleets.len() - 1
        });
        let fleet = &mut self.fleets[i];
        if fleet.name != name {
            fleet.name = name.into();
            self.said = None;
        }
        if fleet.why != why {
            fleet.why = why.into();
        }
        if connected {
            fleet.had = true;
        }
        if connected == fleet.lost.is_some() {
            fleet.lost = (!connected).then_some(now);
            self.said = None;
        }
    }

    /// Whether the fleet `key` took this machine out, which is why it is gone.
    pub fn taken_out(&mut self, key: &str, out: bool) {
        if let Some(fleet) = self.fleets.iter_mut().find(|f| f.key == key && f.out != out) {
            fleet.out = out;
            self.said = None;
        }
    }

    /// The Dashboard no longer reads it.
    pub fn forget_fleet(&mut self, key: &str) {
        self.fleets.retain(|f| f.key != key);
        self.said = None;
    }

    /// The list shows, so nothing need pop up.
    pub fn listed(&mut self) {
        self.pop = None;
    }

    /// Settles what a frame shows. `listing`: the list shows how long ago each
    /// was. `pointed`: the pointer is on the pop-up, which stays meanwhile.
    pub fn frame(&mut self, now: Time, listing: bool, pointed: bool) -> Shown {
        let mut due = None;
        let mut at = |us: u64| due = Some(due.map_or(us, |d: u64| d.min(us)));
        let mut shown = Shown { count: self.listed_now().count(), ..Shown::default() };
        self.pop = self.pop.filter(|pop| (pointed || now.us < pop.until_us + SHRINK_US) && self.notices.iter().any(|n| n.id == pop.id));
        if let Some(pop) = &mut self.pop {
            if pointed {
                pop.until_us = pop.until_us.max(now.us + POP_US / 2);
            }
            shown.popup = pop.id;
            shown.popup_window = pop.window;
            shown.shrunk = now.us.saturating_sub(pop.until_us) as f32 / SHRINK_US as f32;
            at(pop.until_us.max(now.us + 1));
        }
        for lost in self.fleets.iter().filter_map(|f| f.lost) {
            if now.us < lost.us + GRACE_US {
                at(lost.us + GRACE_US);
            }
        }
        let gone = self.gone(now).count();
        shown.failing = gone != 0;
        let said = (gone, now.local_s.div_euclid(DAY_S));
        if self.said != Some(said) {
            self.say(now);
            self.said = Some(said);
        }
        if listing {
            for age in self.listed_now().map(|n| now.local_s - n.at.local_s).filter(|age| (0..HOUR_S).contains(age)) {
                at(now.us + (MINUTE_S - age % MINUTE_S) as u64 * 1_000_000);
            }
        }
        shown.due_us = due.unwrap_or(0);
        shown
    }

    /// The `index`th notice of the list, newest first.
    pub fn get(&self, index: usize) -> Option<&Notice> {
        self.listed_now().rev().nth(index)
    }

    /// What takes over, in words, as of the last frame. Empty when nothing
    /// does.
    pub fn failure(&self) -> &str {
        &self.failure
    }

    /// The `index`th fleet the failure is about.
    pub fn lost(&self, index: usize, now: Time) -> Option<&Fleet> {
        self.gone(now).nth(index)
    }

    fn make(&mut self, post: Post, at: Time, held: Option<Held>) -> Notice {
        self.last_id += 1;
        let Post { text, from, window, place, .. } = post;
        Notice { id: self.last_id, text: text.into(), from: from.into(), window, place: place.into(), at, held }
    }

    fn listed_now(&self) -> impl DoubleEndedIterator<Item = &Notice> {
        self.notices.iter().filter(|n| !n.held.as_ref().is_some_and(|h| h.dismissed))
    }

    fn gone(&self, now: Time) -> impl Iterator<Item = &Fleet> {
        self.fleets.iter().filter(move |f| f.lost.is_some_and(|lost| now.us >= lost.us + GRACE_US))
    }

    fn say(&mut self, now: Time) {
        let mut text = std::mem::take(&mut self.failure);
        text.clear();
        let lost = || self.gone(now).filter(|f| !f.out);
        let gone = lost().count();
        if gone != 0 {
            text.push_str("Not following ");
            let _ = match (gone, self.fleets.len()) {
                (_, 1) => write!(text, "the fleet"),
                (1, _) => write!(text, "{}", lost().map(|f| f.name.as_str()).next().unwrap_or_default()),
                (all, of) if all == of => write!(text, "any of {of} fleets"),
                (some, of) => write!(text, "{some} of {of} fleets"),
            };
            let since = lost().filter(|f| f.had).filter_map(|f| f.lost).map(|lost| lost.local_s).min();
            if let Some(since) = since {
                text.push_str(" since ");
                clock(&mut text, since, now.local_s);
            }
            text.push('.');
            if since.is_some() {
                // A table that is refused leaves the others followed.
                text.push_str(if gone == self.fleets.len() {
                    " What you see may be out of date."
                } else {
                    " What you see there may be out of date."
                });
            }
        }
        for fleet in self.gone(now).filter(|f| f.out) {
            let space = if text.is_empty() { "" } else { " " };
            let _ = write!(text, "{space}This computer no longer has permission in {}.", fleet.name);
            if let Some(lost) = fleet.lost.filter(|_| fleet.had) {
                text.push_str(" What you see there is from ");
                clock(&mut text, lost.local_s, now.local_s);
                text.push('.');
            }
        }
        self.failure = text;
    }
}

impl Notice {
    fn is(&self, post: &Post) -> bool {
        self.text == post.text && self.from == post.from && self.window == post.window && self.place == post.place
    }

    /// Writes when it last happened, as the list says it, over `out`.
    pub fn when(&self, now: Time, out: &mut String) {
        out.clear();
        match now.local_s - self.at.local_s {
            // The clock may have been put back.
            age if age < MINUTE_S => out.push_str("just now"),
            age if age < HOUR_S => {
                let _ = write!(out, "{} min ago", age / MINUTE_S);
            }
            _ => clock(out, self.at.local_s, now.local_s),
        }
    }
}

const MINUTE_S: i64 = 60;
const HOUR_S: i64 = 60 * MINUTE_S;
const DAY_S: i64 = 24 * HOUR_S;

/// `at` as a time of day, with its date when that isn't today's.
fn clock(out: &mut String, at: i64, now: i64) {
    const MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
    let (day, second) = (at.div_euclid(DAY_S), at.rem_euclid(DAY_S));
    if day != now.div_euclid(DAY_S) {
        let (month, date) = month_and_date(day);
        let _ = write!(out, "{date} {} ", MONTHS[month]);
    }
    let _ = write!(out, "{:02}:{:02}", second / HOUR_S, second % HOUR_S / MINUTE_S);
}

/// The month, from 0, and day of the month `day` days after 1 January 1970,
/// counting years from March so a leap day is the last of one.
fn month_and_date(day: i64) -> (usize, i64) {
    let of_era = (day + 719_468).rem_euclid(146_097);
    let year = (of_era - of_era / 1_460 + of_era / 36_524 - of_era / 146_096) / 365;
    let of_year = of_era - (365 * year + year / 4 - year / 100);
    let from_march = (5 * of_year + 2) / 153;
    (((from_march + 2) % 12) as usize, of_year - (153 * from_march + 2) / 5 + 1)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 30 December 2026, 14:02.
    const TWO: i64 = 20_817 * DAY_S + 14 * HOUR_S + 2 * MINUTE_S;

    fn at(s: u64) -> Time {
        Time { us: 1_000_000 + s * 1_000_000, local_s: TWO + s as i64 }
    }

    fn post(text: &str) -> Post<'_> {
        Post { text, from: "Settings", ..Post::default() }
    }

    fn just_done(text: &str) -> Post<'_> {
        Post { just_done: true, window: 7, ..post(text) }
    }

    fn texts(n: &Notices) -> Vec<&str> {
        (0..).map_while(|i| n.get(i)).map(|n| n.text.as_str()).collect()
    }

    fn when(n: &Notices, i: usize, now: Time) -> String {
        let mut out = "left over".into();
        n.get(i).unwrap().when(now, &mut out);
        out
    }

    #[test]
    fn notices_are_listed_newest_first_until_each_is_dismissed() {
        let mut n = Notices::default();
        assert_eq!(n.frame(at(0), false, false), Shown::default());
        let first = n.post(post("one"), at(0));
        n.post(post("two"), at(1));
        assert_eq!(texts(&n), ["two", "one"]);
        let shown = n.frame(at(2), false, false);
        assert_eq!((shown.count, shown.popup, shown.due_us), (2, 0, 0));
        n.dismiss(first);
        assert_eq!(texts(&n), ["two"]);
    }

    #[test]
    fn a_notice_said_again_is_one_notice_from_now() {
        let mut n = Notices::default();
        let id = n.post(post("one"), at(0));
        n.post(post("two"), at(1));
        assert_eq!(n.post(post("one"), at(300)), id);
        assert_eq!(texts(&n), ["one", "two"]);
        assert_eq!(when(&n, 0, at(301)), "just now");
        n.post(Post { from: "elsewhere", ..post("one") }, at(301));
        assert_eq!(texts(&n).len(), 3);
    }

    #[test]
    fn when_is_said_as_an_age_then_a_time_then_a_date() {
        let mut n = Notices::default();
        n.post(post("one"), at(0));
        for (after, said) in [(59, "just now"), (60, "1 min ago"), (3599, "59 min ago"), (3600, "14:02"), (86_400, "30 Dec 14:02")] {
            assert_eq!(when(&n, 0, at(after)), said);
        }
        let back = Time { local_s: TWO - 500, ..at(9) };
        assert_eq!(when(&n, 0, back), "just now");
    }

    #[test]
    fn dates_hold_across_months_and_leap_days() {
        for (day, month, date) in [(0, 0, 1), (59, 2, 1), (11_016, 1, 29), (11_017, 2, 1), (20_817, 11, 30), (20_819, 0, 1), (-1, 11, 31)] {
            assert_eq!(month_and_date(day), (month, date), "{day}");
        }
    }

    #[test]
    fn an_open_list_is_built_again_as_an_age_changes() {
        let mut n = Notices::default();
        n.post(post("one"), at(0));
        assert_eq!(n.frame(at(10), true, false).due_us, at(60).us);
        assert_eq!(n.frame(at(60), true, false).due_us, at(120).us);
        assert_eq!(n.frame(at(4000), true, false).due_us, 0);
        assert_eq!(n.frame(at(10), false, false).due_us, 0);
    }

    #[test]
    fn what_was_just_done_pops_up_then_goes_into_the_count() {
        let mut n = Notices::default();
        let id = n.post(just_done("no"), at(0));
        let shown = n.frame(at(0), false, false);
        assert_eq!((shown.popup, shown.popup_window, shown.shrunk, shown.count), (id, 7, 0.0, 1));
        assert_eq!(shown.due_us, at(0).us + POP_US);
        let half = Time { us: at(0).us + POP_US + SHRINK_US / 2, ..at(7) };
        let shown = n.frame(half, false, false);
        assert_eq!((shown.shrunk, shown.due_us), (0.5, half.us + 1));
        let shown = n.frame(at(8), false, false);
        assert_eq!((shown.popup, shown.due_us, shown.count), (0, 0, 1));
    }

    #[test]
    fn a_popup_stays_under_the_pointer_and_goes_when_read_or_replaced() {
        let mut n = Notices::default();
        let first = n.post(just_done("no"), at(0));
        assert_eq!(n.frame(at(7), false, true).shrunk, 0.0);
        assert_eq!(n.frame(at(10), false, false).popup, first);
        // However late the frame.
        assert_eq!(n.frame(at(60), false, true).popup, first);
        let second = n.post(just_done("not that either"), at(10));
        assert_eq!(n.frame(at(10), false, false).popup, second);
        n.dismiss(second);
        assert_eq!(n.frame(at(10), false, false).popup, 0);
        n.post(just_done("no"), at(11));
        assert_eq!(n.frame(at(11), false, false).popup, first);
        n.listed();
        let shown = n.frame(at(11), true, false);
        assert_eq!((shown.popup, shown.count), (0, 1));
    }

    #[test]
    fn a_held_notice_goes_when_its_source_stops_saying_it() {
        let mut n = Notices::default();
        n.hold("a", &[post("one"), post("two")], at(0));
        n.hold("b", &[post("other")], at(0));
        n.hold("a", &[post("two")], at(5));
        assert_eq!(texts(&n), ["other", "two"]);
        assert_eq!(when(&n, 1, at(60)), "1 min ago");
        n.hold("a", &[], at(6));
        assert_eq!(texts(&n), ["other"]);
    }

    #[test]
    fn a_dismissed_held_notice_stays_away_until_it_comes_back() {
        let mut n = Notices::default();
        n.hold("a", &[post("one")], at(0));
        n.dismiss(n.get(0).unwrap().id);
        n.hold("a", &[post("one")], at(1));
        assert_eq!(n.frame(at(1), false, false).count, 0);
        n.hold("a", &[], at(2));
        n.hold("a", &[post("one")], at(3));
        assert_eq!(texts(&n), ["one"]);
    }

    #[test]
    fn losing_the_fleet_is_said_until_it_is_back() {
        let mut n = Notices::default();
        n.fleet("s", "kiwi", "", true, at(0));
        assert!(!n.frame(at(0), false, false).failing);
        n.fleet("s", "kiwi", "no route", false, at(1));
        let shown = n.frame(at(2), false, false);
        assert_eq!((shown.failing, shown.due_us), (false, at(6).us));
        n.fleet("s", "kiwi", "refused", false, at(5));
        let shown = n.frame(at(6), false, false);
        assert_eq!((shown.failing, shown.count, shown.due_us), (true, 0, 0));
        assert_eq!(n.failure(), "Not following the fleet since 14:02. What you see may be out of date.");
        assert_eq!(n.lost(0, at(6)).unwrap().why, "refused");
        // No ID names it, and a notice of its own hides nothing.
        n.post(just_done("no"), at(7));
        n.dismiss(0);
        assert!(n.frame(at(7), false, false).failing);
        assert!(n.frame(at(86_400), false, false).failing);
        assert_eq!(n.failure(), "Not following the fleet since 30 Dec 14:02. What you see may be out of date.");
        n.fleet("s", "kiwi", "", true, at(86_401));
        assert!(!n.frame(at(86_401), false, false).failing);
        assert_eq!((n.failure(), n.lost(0, at(86_401)).is_none()), ("", true));
    }

    #[test]
    fn a_fleet_that_comes_straight_back_is_not_missed() {
        let mut n = Notices::default();
        n.fleet("s", "kiwi", "", true, at(0));
        n.fleet("s", "kiwi", "", false, at(1));
        n.fleet("s", "kiwi", "", true, at(3));
        n.fleet("s", "kiwi", "", false, at(4));
        assert!(!n.frame(at(7), false, false).failing);
        assert!(n.frame(at(9), false, false).failing);
    }

    #[test]
    fn a_fleet_never_reached_has_nothing_from_then() {
        let mut n = Notices::default();
        n.fleet("s", "kiwi", "", false, at(0));
        n.frame(at(9), false, false);
        assert_eq!(n.failure(), "Not following the fleet.");
        n.forget_fleet("s");
        assert!(!n.frame(at(9), false, false).failing);
        assert_eq!(n.failure(), "");
    }

    #[test]
    fn one_of_several_fleets_is_named() {
        let mut n = Notices::default();
        for name in ["kiwi", "feta", "brie"] {
            n.fleet(name, name, "", true, at(0));
        }
        n.fleet("feta", "feta", "", false, at(0));
        n.frame(at(9), false, false);
        assert_eq!(n.failure(), "Not following feta since 14:02. What you see there may be out of date.");
        n.fleet("kiwi", "kiwi", "", false, at(120));
        n.frame(at(130), false, false);
        assert_eq!(n.failure(), "Not following 2 of 3 fleets since 14:02. What you see there may be out of date.");
        n.fleet("brie", "brie", "", false, at(120));
        n.frame(at(130), false, false);
        assert_eq!(n.failure(), "Not following any of 3 fleets since 14:02. What you see may be out of date.");
    }

    #[test]
    fn a_fleet_that_took_this_machine_out_isnt_a_lost_connection() {
        let mut n = Notices::default();
        n.fleet("s", "lab", "", true, at(0));
        n.fleet("s", "lab", "", false, at(1));
        n.frame(at(9), false, false);
        assert_eq!(n.failure(), "Not following the fleet since 14:02. What you see may be out of date.");
        n.taken_out("s", true);
        n.frame(at(9), false, false);
        assert_eq!(n.failure(), "This computer no longer has permission in lab. What you see there is from 14:02.");
        n.fleet("t", "staging", "", false, at(9));
        n.frame(at(20), false, false);
        assert_eq!(n.failure(), "Not following staging. This computer no longer has permission in lab. What you see there is from 14:02.");
        n.taken_out("s", false);
        n.forget_fleet("t");
        n.frame(at(20), false, false);
        assert!(n.failure().starts_with("Not following the fleet since"));
    }
}
