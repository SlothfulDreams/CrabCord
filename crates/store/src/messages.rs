use std::collections::VecDeque;

use crabcord_api::Snowflake;
use crabcord_api::models::{Message, MessageUpdate, PartialEmoji, Reaction};

/// Upper bound on messages kept per channel; older ones are evicted from the
/// end furthest from what the user is looking at.
pub const MAX_CACHED: usize = 1000;

/// A contiguous window of a channel's history, oldest first.
#[derive(Debug, Default)]
pub struct MessageCache {
    messages: VecDeque<Message>,
    /// More history exists before the first cached message.
    pub has_more_before: bool,
    /// The window does not reach the newest message (after a jump).
    pub has_more_after: bool,
    /// The initial load for this channel happened.
    pub loaded: bool,
    /// Optimistic local echoes awaiting their MESSAGE_CREATE.
    pub pending: Vec<PendingMessage>,
}

#[derive(Debug, Clone)]
pub struct PendingMessage {
    pub nonce: String,
    pub message: Message,
    pub failed: bool,
}

impl MessageCache {
    pub fn iter(&self) -> impl DoubleEndedIterator<Item = &Message> + ExactSizeIterator {
        self.messages.iter()
    }

    pub fn len(&self) -> usize {
        self.messages.len()
    }

    pub fn is_empty(&self) -> bool {
        self.messages.is_empty()
    }

    pub fn get(&self, index: usize) -> Option<&Message> {
        self.messages.get(index)
    }

    pub fn first(&self) -> Option<&Message> {
        self.messages.front()
    }

    pub fn last(&self) -> Option<&Message> {
        self.messages.back()
    }

    pub fn find(&self, id: Snowflake) -> Option<&Message> {
        self.position(id).map(|index| &self.messages[index])
    }

    pub fn position(&self, id: Snowflake) -> Option<usize> {
        self.messages.binary_search_by_key(&id, |m| m.id).ok()
    }

    fn find_mut(&mut self, id: Snowflake) -> Option<&mut Message> {
        let index = self.position(id)?;
        self.messages.get_mut(index)
    }

    /// Replaces the window with the latest page of history (as returned by
    /// the API: newest first). Messages the gateway delivered after the page
    /// was fetched are kept.
    pub fn set_latest(&mut self, mut page: Vec<Message>, limit: usize) {
        self.has_more_before = page.len() >= limit;
        let newest = page.first().map(|m| m.id);
        let live: Vec<Message> = if self.has_more_after {
            Vec::new()
        } else {
            self.messages
                .drain(..)
                .filter(|m| newest.is_none_or(|newest| m.id > newest))
                .collect()
        };
        self.has_more_after = false;
        page.reverse();
        page.extend(live);
        self.messages = page.into();
        self.trim_front();
        self.loaded = true;
    }

    /// Replaces the window with a page centred on a message (a jump).
    pub fn set_around(&mut self, mut page: Vec<Message>, reached_latest: bool) {
        page.sort_by_key(|m| m.id);
        self.messages = page.into();
        self.has_more_before = true;
        self.has_more_after = !reached_latest;
        self.loaded = true;
    }

    /// Adds an older page (newest first, as returned by `before=`).
    pub fn prepend(&mut self, page: Vec<Message>, limit: usize) {
        self.has_more_before = page.len() >= limit;
        let oldest = self.first().map(|m| m.id);
        for message in page {
            if oldest.is_none_or(|oldest| message.id < oldest) {
                self.messages.push_front(message);
            }
        }
        while self.messages.len() > MAX_CACHED {
            self.messages.pop_back();
            self.has_more_after = true;
        }
    }

    /// Adds a newer page (newest first, as returned by `after=`).
    pub fn append_page(&mut self, mut page: Vec<Message>, limit: usize) {
        self.has_more_after = page.len() >= limit;
        page.sort_by_key(|m| m.id);
        let newest = self.last().map(|m| m.id);
        for message in page {
            if newest.is_none_or(|newest| message.id > newest) {
                self.messages.push_back(message);
            }
        }
        self.trim_front();
    }

    /// Handles MESSAGE_CREATE. Returns false if the message landed outside the
    /// cached window (we are viewing older history).
    pub fn push(&mut self, message: Message) -> bool {
        if let Some(nonce) = &message.nonce {
            self.pending
                .retain(|pending| !nonce.matches(&pending.nonce));
        }
        if self.has_more_after {
            return false;
        }
        match self.messages.back() {
            Some(last) if last.id >= message.id => {
                // Out of order (rare); insert in place unless it's a duplicate.
                if let Err(index) = self.messages.binary_search_by_key(&message.id, |m| m.id) {
                    self.messages.insert(index, message);
                }
            }
            _ => self.messages.push_back(message),
        }
        self.trim_front();
        true
    }

    fn trim_front(&mut self) {
        while self.messages.len() > MAX_CACHED {
            self.messages.pop_front();
            self.has_more_before = true;
        }
    }

    pub fn update(&mut self, update: &MessageUpdate) -> bool {
        let Some(existing) = self.find_mut(update.id) else {
            return false;
        };
        match update.apply(existing) {
            Some(message) => {
                *existing = message;
                true
            }
            None => false,
        }
    }

    pub fn remove(&mut self, id: Snowflake) -> bool {
        match self.position(id) {
            Some(index) => {
                self.messages.remove(index);
                true
            }
            None => false,
        }
    }

    /// Counts one vote for (`delta` 1) or against (-1) a poll answer. Your
    /// own votes are applied once, whether from the optimistic update or
    /// the gateway's echo of it.
    pub fn poll_vote(&mut self, message: Snowflake, answer: u64, delta: i64, mine: bool) {
        let Some(poll) = self.find_mut(message).and_then(|m| m.poll.as_mut()) else {
            return;
        };
        if !poll["results"].is_object() {
            poll["results"] = serde_json::json!({ "answer_counts": [], "is_finalized": false });
        }
        if !poll["results"]["answer_counts"].is_array() {
            poll["results"]["answer_counts"] = serde_json::json!([]);
        }
        let Some(counts) = poll["results"]["answer_counts"].as_array_mut() else {
            return;
        };
        let index = match counts.iter().position(|c| c["id"].as_u64() == Some(answer)) {
            Some(index) => index,
            None => {
                counts.push(serde_json::json!({ "id": answer, "count": 0, "me_voted": false }));
                counts.len() - 1
            }
        };
        let entry = &mut counts[index];
        if mine {
            let voted = entry["me_voted"].as_bool().unwrap_or(false);
            if voted == (delta > 0) {
                return;
            }
            entry["me_voted"] = (delta > 0).into();
        }
        let count = entry["count"].as_i64().unwrap_or(0);
        entry["count"] = (count + delta).max(0).into();
    }

    /// The poll answers you have voted for on a message.
    pub fn my_poll_votes(&self, message: Snowflake) -> Vec<u64> {
        self.find(message)
            .and_then(|m| m.poll.as_ref())
            .and_then(|p| p["results"]["answer_counts"].as_array())
            .map(|counts| {
                counts
                    .iter()
                    .filter(|c| c["me_voted"].as_bool() == Some(true))
                    .filter_map(|c| c["id"].as_u64())
                    .collect()
            })
            .unwrap_or_default()
    }

    pub fn add_reaction(
        &mut self,
        message: Snowflake,
        emoji: &PartialEmoji,
        me: bool,
        burst: bool,
    ) -> bool {
        let Some(message) = self.find_mut(message) else {
            return false;
        };
        match message
            .reactions
            .iter_mut()
            .find(|r| same_emoji(&r.emoji, emoji))
        {
            Some(reaction) => {
                // Our own reactions are echoed back; don't double count.
                if me && ((burst && reaction.me_burst) || (!burst && reaction.me)) {
                    return true;
                }
                reaction.count += 1;
                if burst {
                    reaction.count_details.burst += 1;
                    reaction.me_burst |= me;
                } else {
                    reaction.count_details.normal += 1;
                    reaction.me |= me;
                }
            }
            None => {
                let mut reaction = Reaction {
                    count: 1,
                    emoji: emoji.clone(),
                    ..Default::default()
                };
                if burst {
                    reaction.count_details.burst = 1;
                    reaction.me_burst = me;
                } else {
                    reaction.count_details.normal = 1;
                    reaction.me = me;
                }
                message.reactions.push(reaction);
            }
        }
        true
    }

    pub fn remove_reaction(
        &mut self,
        message: Snowflake,
        emoji: &PartialEmoji,
        me: bool,
        burst: bool,
    ) -> bool {
        let Some(message) = self.find_mut(message) else {
            return false;
        };
        let Some(index) = message
            .reactions
            .iter()
            .position(|r| same_emoji(&r.emoji, emoji))
        else {
            return false;
        };
        let reaction = &mut message.reactions[index];
        if me && ((burst && !reaction.me_burst) || (!burst && !reaction.me)) {
            return true;
        }
        reaction.count = reaction.count.saturating_sub(1);
        if burst {
            reaction.count_details.burst = reaction.count_details.burst.saturating_sub(1);
            reaction.me_burst &= !me;
        } else {
            reaction.count_details.normal = reaction.count_details.normal.saturating_sub(1);
            reaction.me &= !me;
        }
        if reaction.count == 0 {
            message.reactions.remove(index);
        }
        true
    }

    pub fn clear_reactions(&mut self, message: Snowflake, emoji: Option<&PartialEmoji>) -> bool {
        let Some(message) = self.find_mut(message) else {
            return false;
        };
        match emoji {
            Some(emoji) => message.reactions.retain(|r| !same_emoji(&r.emoji, emoji)),
            None => message.reactions.clear(),
        }
        true
    }
}

/// Custom emoji compare by ID (names can change); unicode by name.
fn same_emoji(a: &PartialEmoji, b: &PartialEmoji) -> bool {
    match (a.id, b.id) {
        (Some(a), Some(b)) => a == b,
        (None, None) => a.name == b.name,
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn msg(id: u64) -> Message {
        Message {
            id: Snowflake(id),
            ..Default::default()
        }
    }

    #[test]
    fn pages_join_in_order_and_skip_duplicates() {
        let mut cache = MessageCache::default();
        cache.set_latest(vec![msg(5), msg(4), msg(3)], 3);
        assert!(cache.has_more_before);
        cache.prepend(vec![msg(2), msg(1)], 3);
        assert!(!cache.has_more_before);
        let ids: Vec<u64> = cache.iter().map(|m| m.id.0).collect();
        assert_eq!(ids, [1, 2, 3, 4, 5]);
        assert!(cache.push(msg(6)));
        assert!(cache.push(msg(6)) && cache.len() == 6);
        assert!(cache.remove(Snowflake(3)));
        assert_eq!(cache.position(Snowflake(4)), Some(2));
    }

    #[test]
    fn latest_page_keeps_messages_that_arrived_meanwhile() {
        let mut cache = MessageCache::default();
        cache.push(msg(7));
        cache.set_latest(vec![msg(6), msg(5)], 50);
        let ids: Vec<u64> = cache.iter().map(|m| m.id.0).collect();
        assert_eq!(ids, [5, 6, 7]);
    }

    #[test]
    fn detached_window_ignores_new_messages() {
        let mut cache = MessageCache::default();
        cache.set_around(vec![msg(10), msg(9), msg(11)], false);
        assert!(!cache.push(msg(50)));
        cache.append_page(vec![msg(13), msg(12)], 50);
        assert!(!cache.has_more_after);
        assert!(cache.push(msg(50)));
        assert_eq!(cache.last().unwrap().id.0, 50);
    }

    fn poll_cache() -> MessageCache {
        let mut cache = MessageCache::default();
        let mut message = msg(1);
        message.poll = Some(serde_json::json!({
            "answers": [{ "answer_id": 1 }, { "answer_id": 2 }],
            "results": { "answer_counts": [{ "id": 2, "count": 3, "me_voted": false }] }
        }));
        cache.set_latest(vec![message], 50);
        cache
    }

    fn poll_count(cache: &MessageCache, answer: u64) -> i64 {
        cache.find(Snowflake(1)).unwrap().poll.as_ref().unwrap()["results"]["answer_counts"]
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["id"].as_u64() == Some(answer))
            .map_or(0, |c| c["count"].as_i64().unwrap())
    }

    #[test]
    fn own_poll_vote_and_its_echo_count_once() {
        let mut cache = poll_cache();
        cache.poll_vote(Snowflake(1), 1, 1, true);
        cache.poll_vote(Snowflake(1), 1, 1, true);
        assert_eq!(poll_count(&cache, 1), 1);
    }

    #[test]
    fn other_peoples_poll_votes_always_count() {
        let mut cache = poll_cache();
        cache.poll_vote(Snowflake(1), 2, 1, false);
        cache.poll_vote(Snowflake(1), 2, 1, false);
        assert_eq!(poll_count(&cache, 2), 5);
    }

    #[test]
    fn taking_back_a_poll_vote_clears_it() {
        let mut cache = poll_cache();
        cache.poll_vote(Snowflake(1), 2, 1, true);
        cache.poll_vote(Snowflake(1), 2, -1, true);
        assert_eq!(
            (poll_count(&cache, 2), cache.my_poll_votes(Snowflake(1))),
            (3, vec![])
        );
    }

    #[test]
    fn reaction_echoes_count_once() {
        let mut cache = MessageCache::default();
        cache.set_latest(vec![msg(1)], 50);
        let thumbs = PartialEmoji::unicode("👍");
        cache.add_reaction(Snowflake(1), &thumbs, true, false);
        // Gateway echo of our own reaction.
        cache.add_reaction(Snowflake(1), &thumbs, true, false);
        cache.add_reaction(Snowflake(1), &thumbs, false, false);
        let reaction = &cache.find(Snowflake(1)).unwrap().reactions[0];
        assert_eq!((reaction.count, reaction.me), (2, true));
        cache.remove_reaction(Snowflake(1), &thumbs, true, false);
        cache.remove_reaction(Snowflake(1), &thumbs, false, false);
        assert!(cache.find(Snowflake(1)).unwrap().reactions.is_empty());
    }
}
