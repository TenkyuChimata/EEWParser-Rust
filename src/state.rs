//! Optional, in-memory delivery policy. Parsing itself is stateless.
use crate::{EewInformation, InfoType, NcnConvention, Product, SourceFormat, Status};
use std::{
    cmp::Ordering,
    collections::{HashMap, hash_map::Entry},
    hash::{Hash, Hasher},
};
use time::OffsetDateTime;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ProductFamily {
    /// XML VXSE44 only; VXSE45 carries different information.
    Forecast,
    /// XML VXSE45, including long-period ground-motion forecasts.
    GroundMotionForecast,
    /// Code forecasts do not identify an XML product and remain independent.
    TelegramForecast,
    Warning,
    RealTimeIntensity,
}
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct EventKey {
    pub event_id: String,
    pub product: ProductFamily,
    pub status: Status,
}
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Lifecycle {
    #[default]
    Active,
    Final,
    Canceled,
}
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EventState {
    /// Serial of the latest accepted report. Cancellations use a separate number.
    pub latest_serial: Option<u32>,
    /// Whether an accepted report carried a final marker. Cancellation is separate.
    pub is_final: bool,
    pub is_cancelled: bool,
    pub lifecycle: Lifecycle,
    /// Latest known control or transmission time, retaining its UTC offset.
    /// This field has nanosecond precision. Ordering uses all supplied digits.
    /// An undated report does not erase it.
    pub latest_message_time: Option<OffsetDateTime>,
    pub cancellation_serial: Option<u32>,
    subnanosecond: Box<str>,
    last_time_source: Option<SourceFormat>,
    last_fingerprint: Option<u64>,
}
impl EventState {
    fn record_time(&mut self, source: SourceFormat, time: Option<(OffsetDateTime, &str)>) {
        self.last_time_source = time.map(|_| source);
        if let Some((instant, tail)) = time {
            self.latest_message_time = Some(instant);
            self.subnanosecond = tail.into();
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EventDecision {
    Accepted,
    Duplicate,
    OlderThanLatest,
    Final,
    Cancelled {
        existed: bool,
    },
    /// The default policy never revives a canceled series automatically.
    AfterCancellation,
    /// A correction after cancellation needs application policy; no resurrection.
    CorrectionAfterCancellation,
    IgnoredTest,
    MissingIdentity,
    /// An explicit historical NCN7 corrects an erroneous cancellation.
    Reinstated,
    /// A supplied control or transmission time was invalid. No state was changed.
    /// This can occur for externally deserialized or manually built messages.
    InvalidTimestamp,
}
// Keep fixed-width IDs inline so observing an existing series doesn't
// allocate a new String for every incoming report.
type Series = ([u8; 14], ProductFamily, Status);

impl EventKey {
    fn series(&self) -> Option<Series> {
        Some((
            *self.event_id.as_bytes().as_array()?,
            self.product,
            self.status.clone(),
        ))
    }
}

#[derive(Debug, Default)]
pub struct EventTracker {
    events: HashMap<Series, EventState>,
}
impl EventTracker {
    pub fn new() -> Self {
        Self::default()
    }
    pub fn key(message: &EewInformation) -> Option<EventKey> {
        let (_, product, status) = Self::series(message)?;
        Some(EventKey {
            event_id: message.event_id()?.to_owned(),
            product,
            status,
        })
    }
    fn series(message: &EewInformation) -> Option<Series> {
        let product = match message.product() {
            Product::Warning => ProductFamily::Warning,
            Product::RealTimeIntensity => ProductFamily::RealTimeIntensity,
            Product::Forecast => ProductFamily::Forecast,
            Product::GroundMotionForecast => ProductFamily::GroundMotionForecast,
            Product::TelegramForecast => ProductFamily::TelegramForecast,
            _ => return None,
        };
        let id = message.event_id()?.as_bytes().as_array()?;
        if !id.iter().all(u8::is_ascii_digit) {
            return None;
        }
        Some((*id, product, message.header.status.clone()?))
    }
    pub fn observe(&mut self, message: &EewInformation) -> EventDecision {
        if message.product() == Product::Test {
            return EventDecision::IgnoredTest;
        }
        let Some(key) = Self::series(message) else {
            return EventDecision::MissingIdentity;
        };
        let (clock, raw) = if let Some(control) = message.header.press_date_time.as_deref() {
            (SourceFormat::Xml, Some(control))
        } else {
            let sent = message
                .source
                .as_ref()
                .filter(|s| s.format == SourceFormat::Telegram)
                .and_then(|s| s.sent_at.as_deref());
            (SourceFormat::Telegram, sent)
        };
        let time = raw.and_then(crate::timestamp::parse);
        if raw.is_some() && time.is_none() {
            return EventDecision::InvalidTimestamp;
        }
        let (state, existed) = match self.events.entry(key) {
            Entry::Occupied(entry) => (entry.into_mut(), true),
            Entry::Vacant(entry) => (entry.insert(EventState::default()), false),
        };
        let serial = message.serial();
        let correction = message.header.info_type == Some(InfoType::Correction);
        let latest = state
            .latest_message_time
            .map(|t| (t, state.subnanosecond.as_ref()));
        let order = time.zip(latest).map(|(a, b)| a.cmp(&b));
        // Serial and lifecycle distinguish ordinary publications. Corrections
        // and unnumbered reports can share headers but differ in content.
        let fingerprint =
            (correction || serial.is_none() || (message.is_canceled() && time.is_none()))
                .then(|| fingerprint(message));
        if fingerprint.is_some() && state.last_fingerprint == fingerprint {
            return EventDecision::Duplicate;
        }
        if message.is_canceled() {
            if state.is_cancelled && time == latest && serial == state.cancellation_serial {
                return EventDecision::Duplicate;
            }
            if order == Some(Ordering::Less) {
                return EventDecision::OlderThanLatest;
            }
            state.is_cancelled = true;
            state.lifecycle = Lifecycle::Canceled;
            state.cancellation_serial = serial;
            state.record_time(clock, time);
            state.last_fingerprint = fingerprint;
            return EventDecision::Cancelled { existed };
        }
        let reinstate = state.is_cancelled
            && correction
            && matches!(
                message.product(),
                Product::TelegramForecast | Product::RealTimeIntensity
            )
            && message
                .source
                .as_ref()
                .and_then(|s| s.telegram.as_ref())
                .is_some_and(|c| {
                    c.ncn_convention == NcnConvention::Legacy2013
                        && c.ncn.as_deref().is_some_and(|n| n.starts_with('7'))
                });
        if state.is_cancelled && !reinstate {
            return if correction {
                EventDecision::CorrectionAfterCancellation
            } else {
                EventDecision::AfterCancellation
            };
        }
        if order == Some(Ordering::Less) {
            return EventDecision::OlderThanLatest;
        }
        // JMA XML operations guide §2.1.3.2: a later Control/DateTime
        // supersedes the old XML even if the serial is repeated or smaller.
        // For ties and undated reports use serials. Telegram transmission
        // time alone cannot turn a retransmission into a new publication.
        let newer = state.last_time_source.is_some() && order == Some(Ordering::Greater);
        let both_xml =
            clock == SourceFormat::Xml && state.last_time_source == Some(SourceFormat::Xml);
        if let (Some(serial), Some(previous)) = (serial, state.latest_serial)
            && !(newer && (both_xml || correction))
            && !reinstate
        {
            if serial < previous {
                return EventDecision::OlderThanLatest;
            }
            if serial == previous && !correction && (!message.is_last_info() || state.is_final) {
                return EventDecision::Duplicate;
            }
        }
        state.latest_serial = serial.or(state.latest_serial);
        if reinstate {
            state.is_cancelled = false;
            state.cancellation_serial = None;
        }
        // A warning can carry a final forecast without ending the warning series.
        state.is_final = message.is_last_info();
        state.lifecycle = if state.is_final {
            Lifecycle::Final
        } else {
            Lifecycle::Active
        };
        state.record_time(clock, time);
        state.last_fingerprint = fingerprint;
        if reinstate {
            EventDecision::Reinstated
        } else if state.is_final {
            EventDecision::Final
        } else {
            EventDecision::Accepted
        }
    }
    /// Explicit product/status lookup. VXSE44, VXSE45 and code forecasts have
    /// separate states: a code forecast does not identify either XML product.
    pub fn state(&self, key: &EventKey) -> Option<&EventState> {
        self.events.get(&key.series()?)
    }
    /// Explicitly forget a series (for retention or application-approved restart).
    pub fn remove(&mut self, key: &EventKey) -> Option<EventState> {
        self.events.remove(&key.series()?)
    }
    pub fn clear(&mut self) {
        self.events.clear();
    }
    pub fn len(&self) -> usize {
        self.events.len()
    }
    pub fn is_empty(&self) -> bool {
        self.events.is_empty()
    }
}
fn fingerprint(m: &EewInformation) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    // Reference JSON can legitimately omit Source and a report serial. Its
    // payload still distinguishes reports and same-second corrections.
    m.hash(&mut h);
    h.finish()
}
