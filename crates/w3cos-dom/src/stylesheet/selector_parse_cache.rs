use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use super::selector_filter::AncestorBloom;
use super::{Combinator, CompoundSelector};

pub(super) struct ParsedSelectorChain {
    pub(super) chain: Vec<CompoundSelector>,
    pub(super) combinators: Vec<Combinator>,
    pub(super) ancestor_filter: AncestorBloom,
}

impl ParsedSelectorChain {
    fn new(chain: Vec<CompoundSelector>, combinators: Vec<Combinator>) -> Self {
        Self {
            ancestor_filter: AncestorBloom::for_rule(&chain, &combinators),
            chain,
            combinators,
        }
    }
}

pub(super) const SELECTOR_PARSE_CACHE_CAPACITY: usize = 512;

struct CacheEntry {
    parsed: Option<Rc<ParsedSelectorChain>>,
    last_used: u64,
}

#[derive(Default)]
struct SelectorParseCache {
    entries: HashMap<String, CacheEntry>,
    clock: u64,
    #[cfg(test)]
    parse_count: usize,
}

impl SelectorParseCache {
    fn get_or_parse(
        &mut self,
        selector: &str,
        parse: impl FnOnce(&str) -> Option<(Vec<CompoundSelector>, Vec<Combinator>)>,
    ) -> Option<Rc<ParsedSelectorChain>> {
        self.clock = self.clock.wrapping_add(1);
        if let Some(entry) = self.entries.get_mut(selector) {
            entry.last_used = self.clock;
            return entry.parsed.clone();
        }

        #[cfg(test)]
        {
            self.parse_count += 1;
        }
        let parsed = parse(selector)
            .map(|(chain, combinators)| Rc::new(ParsedSelectorChain::new(chain, combinators)));
        if self.entries.len() >= SELECTOR_PARSE_CACHE_CAPACITY
            && let Some(oldest) = self
                .entries
                .iter()
                .min_by_key(|(_, entry)| entry.last_used)
                .map(|(selector, _)| selector.clone())
        {
            self.entries.remove(&oldest);
        }
        self.entries.insert(
            selector.to_string(),
            CacheEntry {
                parsed: parsed.clone(),
                last_used: self.clock,
            },
        );
        parsed
    }
}

thread_local! {
    static SELECTOR_PARSE_CACHE: RefCell<SelectorParseCache> =
        RefCell::new(SelectorParseCache::default());
}

pub(super) fn get_or_parse(
    selector: &str,
    parse: impl FnOnce(&str) -> Option<(Vec<CompoundSelector>, Vec<Combinator>)>,
) -> Option<Rc<ParsedSelectorChain>> {
    SELECTOR_PARSE_CACHE.with(|cache| cache.borrow_mut().get_or_parse(selector, parse))
}

#[cfg(test)]
pub(super) fn clear_for_test() {
    SELECTOR_PARSE_CACHE.with(|cache| *cache.borrow_mut() = SelectorParseCache::default());
    SELECTOR_LIST_CACHE.with(|cache| *cache.borrow_mut() = SelectorListCache::default());
    SELECTOR_SPLIT_CACHE.with(|cache| *cache.borrow_mut() = SelectorSplitCache::default());
}

#[cfg(test)]
pub(super) fn parse_count_for_test() -> usize {
    SELECTOR_PARSE_CACHE.with(|cache| cache.borrow().parse_count)
}

/// Parsed selector lists (comma groups) keyed by the selector text as passed
/// by the caller. Pseudo-class arguments (`:not()`, `:is()`, `:where()`) and
/// DOM selector lists are re-matched on every node, so caching the split and
/// parsed list avoids re-splitting and re-allocating the group each time.
/// Invalid lists are cached as `None`, like single chains.
#[derive(Default)]
struct SelectorListCache {
    entries: HashMap<String, ListCacheEntry>,
    clock: u64,
    #[cfg(test)]
    parse_count: usize,
}

struct ListCacheEntry {
    parsed: Option<Rc<[Rc<ParsedSelectorChain>]>>,
    last_used: u64,
}

/// Selector groups split on top-level commas, keyed by the group text.
/// `:has()` splits its relative selector list on every evaluation.
#[derive(Default)]
struct SelectorSplitCache {
    entries: HashMap<String, SplitCacheEntry>,
    clock: u64,
    #[cfg(test)]
    split_count: usize,
}

struct SplitCacheEntry {
    parts: Rc<[Box<str>]>,
    last_used: u64,
}

fn evict_oldest<V>(entries: &mut HashMap<String, V>, last_used: impl Fn(&V) -> u64) {
    if entries.len() >= SELECTOR_PARSE_CACHE_CAPACITY
        && let Some(oldest) = entries
            .iter()
            .min_by_key(|(_, entry)| last_used(entry))
            .map(|(selector, _)| selector.clone())
    {
        entries.remove(&oldest);
    }
}

impl SelectorListCache {
    fn get_or_parse(
        &mut self,
        selector: &str,
        parse: impl FnOnce(&str) -> Option<Vec<Rc<ParsedSelectorChain>>>,
    ) -> Option<Rc<[Rc<ParsedSelectorChain>]>> {
        self.clock = self.clock.wrapping_add(1);
        if let Some(entry) = self.entries.get_mut(selector) {
            entry.last_used = self.clock;
            return entry.parsed.clone();
        }
        #[cfg(test)]
        {
            self.parse_count += 1;
        }
        let parsed = parse(selector).map(Rc::from);
        evict_oldest(&mut self.entries, |entry| entry.last_used);
        self.entries.insert(
            selector.to_string(),
            ListCacheEntry {
                parsed: parsed.clone(),
                last_used: self.clock,
            },
        );
        parsed
    }
}

impl SelectorSplitCache {
    fn get_or_split(
        &mut self,
        selector: &str,
        split: impl FnOnce(&str) -> Vec<String>,
    ) -> Rc<[Box<str>]> {
        self.clock = self.clock.wrapping_add(1);
        if let Some(entry) = self.entries.get_mut(selector) {
            entry.last_used = self.clock;
            return entry.parts.clone();
        }
        #[cfg(test)]
        {
            self.split_count += 1;
        }
        let parts: Rc<[Box<str>]> = split(selector)
            .into_iter()
            .map(String::into_boxed_str)
            .collect();
        evict_oldest(&mut self.entries, |entry| entry.last_used);
        self.entries.insert(
            selector.to_string(),
            SplitCacheEntry {
                parts: parts.clone(),
                last_used: self.clock,
            },
        );
        parts
    }
}

thread_local! {
    static SELECTOR_LIST_CACHE: RefCell<SelectorListCache> =
        RefCell::new(SelectorListCache::default());
    static SELECTOR_SPLIT_CACHE: RefCell<SelectorSplitCache> =
        RefCell::new(SelectorSplitCache::default());
}

pub(super) fn get_or_parse_list(
    selector: &str,
    parse: impl FnOnce(&str) -> Option<Vec<Rc<ParsedSelectorChain>>>,
) -> Option<Rc<[Rc<ParsedSelectorChain>]>> {
    SELECTOR_LIST_CACHE.with(|cache| cache.borrow_mut().get_or_parse(selector, parse))
}

pub(super) fn get_or_split(
    selector: &str,
    split: impl FnOnce(&str) -> Vec<String>,
) -> Rc<[Box<str>]> {
    SELECTOR_SPLIT_CACHE.with(|cache| cache.borrow_mut().get_or_split(selector, split))
}

#[cfg(test)]
pub(super) fn list_parse_count_for_test() -> usize {
    SELECTOR_LIST_CACHE.with(|cache| cache.borrow().parse_count)
}

#[cfg(test)]
pub(super) fn split_count_for_test() -> usize {
    SELECTOR_SPLIT_CACHE.with(|cache| cache.borrow().split_count)
}

#[cfg(test)]
pub(super) fn list_cache_len_for_test() -> (usize, usize) {
    (
        SELECTOR_LIST_CACHE.with(|cache| cache.borrow().entries.len()),
        SELECTOR_SPLIT_CACHE.with(|cache| cache.borrow().entries.len()),
    )
}
