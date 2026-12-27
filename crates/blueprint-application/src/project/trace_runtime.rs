use std::{
    fs::{self, OpenOptions},
    future::Future,
    io::{Read, Write},
    panic,
    pin::Pin,
    sync::{
        Mutex, Once, OnceLock,
        atomic::{AtomicU64, Ordering},
    },
    task::{Context, Poll},
    time::{Duration, Instant},
};

static NEXT_CALL: AtomicU64 = AtomicU64::new(1);
static NEXT_TASK: AtomicU64 = AtomicU64::new(1);
static NEXT_DEBUG_OBJECT: AtomicU64 = AtomicU64::new(1);
static PANIC_HOOK: Once = Once::new();
static DEBUG_OBJECTS: OnceLock<Mutex<std::collections::HashMap<(String, usize), u64>>> =
    OnceLock::new();
const MAX_EVENT_FILE_BYTES: u64 = 8 * 1024 * 1024;
const MAX_WATCH_VALUE_CHARS: usize = 159;
const MAX_WATCH_NAME_CHARS: usize = 64;
const MAX_TRACE_SNAPSHOT_NODES: usize = 256;
const MAX_TRACE_SNAPSHOT_DEPTH: usize = 8;

#[derive(Clone, Debug)]
pub struct TraceValueSnapshot {
    pub type_name: String,
    pub display: String,
    pub children: Vec<TraceValueField>,
}

#[derive(Clone, Debug)]
pub struct TraceValueField {
    pub name: String,
    pub value: TraceValueSnapshot,
}

#[derive(Debug)]
pub struct TraceSnapshotBudget {
    remaining: usize,
}

impl Default for TraceSnapshotBudget {
    fn default() -> Self {
        Self {
            remaining: MAX_TRACE_SNAPSHOT_NODES,
        }
    }
}

impl TraceSnapshotBudget {
    pub fn take(&mut self, depth: usize) -> bool {
        if depth >= MAX_TRACE_SNAPSHOT_DEPTH || self.remaining == 0 {
            return false;
        }
        self.remaining -= 1;
        true
    }

    pub fn is_empty(&self) -> bool {
        self.remaining == 0
    }
}

impl TraceValueSnapshot {
    pub fn leaf(type_name: impl Into<String>, display: impl Into<String>) -> Self {
        let display = display.into();
        let mut characters = display.chars();
        let bounded = characters
            .by_ref()
            .take(MAX_WATCH_VALUE_CHARS)
            .collect::<String>();
        let display = if characters.next().is_some() {
            let mut bounded = bounded;
            bounded.push('…');
            bounded
        } else {
            display
        };
        Self {
            type_name: type_name.into(),
            display,
            children: Vec::new(),
        }
    }

    pub fn truncated(type_name: impl Into<String>) -> Self {
        Self::leaf(type_name, "… (snapshot limit reached)")
    }

    pub fn to_json(&self) -> String {
        let children = self
            .children
            .iter()
            .map(|field| {
                format!(
                    "{{\"name\":{},\"value\":{}}}",
                    json_string(&field.name),
                    field.value.to_json()
                )
            })
            .collect::<Vec<_>>()
            .join(",");
        format!(
            "{{\"type_name\":{},\"display\":{},\"children\":[{children}]}}",
            json_string(&self.type_name),
            json_string(&self.display),
        )
    }
}

pub trait TraceSnapshot {
    fn trace_snapshot(&self, budget: &mut TraceSnapshotBudget, depth: usize) -> TraceValueSnapshot;
    fn trace_selected(&self, path: &[&str]) -> Option<TraceValueSnapshot> {
        match path.split_first() {
            None => Some(self.trace_snapshot(&mut TraceSnapshotBudget::default(), 0)),
            Some((field, tail)) => self.trace_member(field, tail),
        }
    }

    fn trace_member(&self, field: &str, tail: &[&str]) -> Option<TraceValueSnapshot> {
        // Preserve snapshot-only fields, such as enum variants. An index must
        // be handled by a known sequence, never by a user-defined Index impl.
        let mut value = self.trace_snapshot(&mut TraceSnapshotBudget::default(), 0);
        for name in std::iter::once(field).chain(tail.iter().copied()) {
            value = value
                .children
                .into_iter()
                .find(|child| child.name == name)?
                .value;
        }
        Some(value)
    }
}

macro_rules! trace_sequence_member {
    () => {
        fn trace_member(&self, field: &str, tail: &[&str]) -> Option<TraceValueSnapshot> {
            let index = field
                .strip_prefix('[')?
                .strip_suffix(']')?
                .parse::<usize>()
                .ok()?;
            self.get(index)?.trace_selected(tail)
        }
    };
}

macro_rules! trace_pointer_member {
    () => {
        fn trace_member(&self, field: &str, tail: &[&str]) -> Option<TraceValueSnapshot> {
            T::trace_member(self, field, tail)
        }
    };
}

macro_rules! trace_snapshot_leaf {
    ($($ty:ty),* $(,)?) => {
        $(
            impl TraceSnapshot for $ty {
                fn trace_snapshot(
                    &self,
                    budget: &mut TraceSnapshotBudget,
                    depth: usize,
                ) -> TraceValueSnapshot {
                    if !budget.take(depth) {
                        return TraceValueSnapshot::truncated(std::any::type_name::<Self>());
                    }
                    TraceValueSnapshot::leaf(std::any::type_name::<Self>(), format!("{self:?}"))
                }
            }
        )*
    };
}

macro_rules! trace_snapshot_nonzero {
    ($($ty:ty),* $(,)?) => {
        $(
            impl TraceSnapshot for $ty {
                fn trace_snapshot(
                    &self,
                    budget: &mut TraceSnapshotBudget,
                    depth: usize,
                ) -> TraceValueSnapshot {
                    if !budget.take(depth) {
                        return TraceValueSnapshot::truncated(std::any::type_name::<Self>());
                    }
                    TraceValueSnapshot {
                        type_name: std::any::type_name::<Self>().into(),
                        display: self.to_string(),
                        children: vec![TraceValueField {
                            name: "value".into(),
                            value: self.get().trace_snapshot(budget, depth + 1),
                        }],
                    }
                }
            }
        )*
    };
}

trace_snapshot_leaf!(
    (),
    bool,
    char,
    i8,
    i16,
    i32,
    i64,
    i128,
    isize,
    u8,
    u16,
    u32,
    u64,
    u128,
    usize,
    f32,
    f64
);

trace_snapshot_nonzero!(
    std::num::NonZeroI8,
    std::num::NonZeroI16,
    std::num::NonZeroI32,
    std::num::NonZeroI64,
    std::num::NonZeroI128,
    std::num::NonZeroIsize,
    std::num::NonZeroU8,
    std::num::NonZeroU16,
    std::num::NonZeroU32,
    std::num::NonZeroU64,
    std::num::NonZeroU128,
    std::num::NonZeroUsize,
);

impl TraceSnapshot for Duration {
    fn trace_snapshot(&self, budget: &mut TraceSnapshotBudget, depth: usize) -> TraceValueSnapshot {
        if !budget.take(depth) {
            return TraceValueSnapshot::truncated(std::any::type_name::<Self>());
        }
        TraceValueSnapshot {
            type_name: std::any::type_name::<Self>().into(),
            display: format!("{self:?}"),
            children: vec![
                TraceValueField {
                    name: "seconds".into(),
                    value: self.as_secs().trace_snapshot(budget, depth + 1),
                },
                TraceValueField {
                    name: "subsecond_nanos".into(),
                    value: self.subsec_nanos().trace_snapshot(budget, depth + 1),
                },
            ],
        }
    }
}

impl TraceSnapshot for std::time::SystemTime {
    fn trace_snapshot(&self, budget: &mut TraceSnapshotBudget, depth: usize) -> TraceValueSnapshot {
        if !budget.take(depth) {
            return TraceValueSnapshot::truncated(std::any::type_name::<Self>());
        }
        let (name, offset) = match self.duration_since(std::time::UNIX_EPOCH) {
            Ok(offset) => ("since_epoch", offset),
            Err(error) => ("before_epoch", error.duration()),
        };
        TraceValueSnapshot {
            type_name: std::any::type_name::<Self>().into(),
            display: if name == "since_epoch" {
                format!("{} seconds since UNIX epoch", offset.as_secs())
            } else {
                format!("{} seconds before UNIX epoch", offset.as_secs())
            },
            children: vec![TraceValueField {
                name: name.into(),
                value: offset.trace_snapshot(budget, depth + 1),
            }],
        }
    }
}

impl TraceSnapshot for std::net::IpAddr {
    fn trace_snapshot(&self, budget: &mut TraceSnapshotBudget, depth: usize) -> TraceValueSnapshot {
        if !budget.take(depth) {
            return TraceValueSnapshot::truncated(std::any::type_name::<Self>());
        }
        let (variant, address): (&str, &dyn IpAddressSnapshot) = match self {
            Self::V4(address) => ("v4", address),
            Self::V6(address) => ("v6", address),
        };
        TraceValueSnapshot {
            type_name: std::any::type_name::<Self>().into(),
            display: self.to_string(),
            children: vec![TraceValueField {
                name: variant.into(),
                value: address.snapshot_ip_address(budget, depth + 1),
            }],
        }
    }
}

trait IpAddressSnapshot {
    fn snapshot_ip_address(
        &self,
        budget: &mut TraceSnapshotBudget,
        depth: usize,
    ) -> TraceValueSnapshot;
}

impl IpAddressSnapshot for std::net::Ipv4Addr {
    fn snapshot_ip_address(
        &self,
        budget: &mut TraceSnapshotBudget,
        depth: usize,
    ) -> TraceValueSnapshot {
        TraceSnapshot::trace_snapshot(self, budget, depth)
    }
}

impl IpAddressSnapshot for std::net::Ipv6Addr {
    fn snapshot_ip_address(
        &self,
        budget: &mut TraceSnapshotBudget,
        depth: usize,
    ) -> TraceValueSnapshot {
        TraceSnapshot::trace_snapshot(self, budget, depth)
    }
}

impl TraceSnapshot for std::net::Ipv4Addr {
    fn trace_snapshot(&self, budget: &mut TraceSnapshotBudget, depth: usize) -> TraceValueSnapshot {
        if !budget.take(depth) {
            return TraceValueSnapshot::truncated(std::any::type_name::<Self>());
        }
        TraceValueSnapshot {
            type_name: std::any::type_name::<Self>().into(),
            display: self.to_string(),
            children: vec![
                TraceValueField {
                    name: "octets".into(),
                    value: self.octets().trace_snapshot(budget, depth + 1),
                },
                TraceValueField {
                    name: "is_loopback".into(),
                    value: self.is_loopback().trace_snapshot(budget, depth + 1),
                },
                TraceValueField {
                    name: "is_private".into(),
                    value: self.is_private().trace_snapshot(budget, depth + 1),
                },
            ],
        }
    }
}

impl TraceSnapshot for std::net::Ipv6Addr {
    fn trace_snapshot(&self, budget: &mut TraceSnapshotBudget, depth: usize) -> TraceValueSnapshot {
        if !budget.take(depth) {
            return TraceValueSnapshot::truncated(std::any::type_name::<Self>());
        }
        TraceValueSnapshot {
            type_name: std::any::type_name::<Self>().into(),
            display: self.to_string(),
            children: vec![
                TraceValueField {
                    name: "segments".into(),
                    value: self.segments().trace_snapshot(budget, depth + 1),
                },
                TraceValueField {
                    name: "is_loopback".into(),
                    value: self.is_loopback().trace_snapshot(budget, depth + 1),
                },
                TraceValueField {
                    name: "is_multicast".into(),
                    value: self.is_multicast().trace_snapshot(budget, depth + 1),
                },
            ],
        }
    }
}

impl TraceSnapshot for std::net::SocketAddr {
    fn trace_snapshot(&self, budget: &mut TraceSnapshotBudget, depth: usize) -> TraceValueSnapshot {
        if !budget.take(depth) {
            return TraceValueSnapshot::truncated(std::any::type_name::<Self>());
        }
        TraceValueSnapshot {
            type_name: std::any::type_name::<Self>().into(),
            display: self.to_string(),
            children: vec![
                TraceValueField {
                    name: "ip".into(),
                    value: self.ip().trace_snapshot(budget, depth + 1),
                },
                TraceValueField {
                    name: "port".into(),
                    value: self.port().trace_snapshot(budget, depth + 1),
                },
            ],
        }
    }
}

impl TraceSnapshot for std::net::SocketAddrV4 {
    fn trace_snapshot(&self, budget: &mut TraceSnapshotBudget, depth: usize) -> TraceValueSnapshot {
        if !budget.take(depth) {
            return TraceValueSnapshot::truncated(std::any::type_name::<Self>());
        }
        TraceValueSnapshot {
            type_name: std::any::type_name::<Self>().into(),
            display: self.to_string(),
            children: vec![
                TraceValueField {
                    name: "ip".into(),
                    value: self.ip().trace_snapshot(budget, depth + 1),
                },
                TraceValueField {
                    name: "port".into(),
                    value: self.port().trace_snapshot(budget, depth + 1),
                },
            ],
        }
    }
}

impl TraceSnapshot for std::net::SocketAddrV6 {
    fn trace_snapshot(&self, budget: &mut TraceSnapshotBudget, depth: usize) -> TraceValueSnapshot {
        if !budget.take(depth) {
            return TraceValueSnapshot::truncated(std::any::type_name::<Self>());
        }
        TraceValueSnapshot {
            type_name: std::any::type_name::<Self>().into(),
            display: self.to_string(),
            children: vec![
                TraceValueField {
                    name: "ip".into(),
                    value: self.ip().trace_snapshot(budget, depth + 1),
                },
                TraceValueField {
                    name: "port".into(),
                    value: self.port().trace_snapshot(budget, depth + 1),
                },
                TraceValueField {
                    name: "flowinfo".into(),
                    value: self.flowinfo().trace_snapshot(budget, depth + 1),
                },
                TraceValueField {
                    name: "scope_id".into(),
                    value: self.scope_id().trace_snapshot(budget, depth + 1),
                },
            ],
        }
    }
}

impl TraceSnapshot for std::path::PathBuf {
    fn trace_snapshot(&self, budget: &mut TraceSnapshotBudget, depth: usize) -> TraceValueSnapshot {
        if !budget.take(depth) {
            return TraceValueSnapshot::truncated(std::any::type_name::<Self>());
        }
        TraceValueSnapshot::leaf(std::any::type_name::<Self>(), self.display().to_string())
    }
}

impl TraceSnapshot for std::path::Path {
    fn trace_snapshot(&self, budget: &mut TraceSnapshotBudget, depth: usize) -> TraceValueSnapshot {
        if !budget.take(depth) {
            return TraceValueSnapshot::truncated(std::any::type_name::<Self>());
        }
        TraceValueSnapshot::leaf(std::any::type_name::<Self>(), self.display().to_string())
    }
}

impl TraceSnapshot for std::ffi::OsString {
    fn trace_snapshot(&self, budget: &mut TraceSnapshotBudget, depth: usize) -> TraceValueSnapshot {
        if !budget.take(depth) {
            return TraceValueSnapshot::truncated(std::any::type_name::<Self>());
        }
        TraceValueSnapshot::leaf(
            std::any::type_name::<Self>(),
            self.to_string_lossy().into_owned(),
        )
    }
}

impl TraceSnapshot for std::ffi::OsStr {
    fn trace_snapshot(&self, budget: &mut TraceSnapshotBudget, depth: usize) -> TraceValueSnapshot {
        if !budget.take(depth) {
            return TraceValueSnapshot::truncated(std::any::type_name::<Self>());
        }
        TraceValueSnapshot::leaf(
            std::any::type_name::<Self>(),
            self.to_string_lossy().into_owned(),
        )
    }
}

impl TraceSnapshot for String {
    fn trace_snapshot(&self, budget: &mut TraceSnapshotBudget, depth: usize) -> TraceValueSnapshot {
        if !budget.take(depth) {
            return TraceValueSnapshot::truncated(std::any::type_name::<Self>());
        }
        TraceValueSnapshot::leaf(std::any::type_name::<Self>(), self.clone())
    }
}

impl TraceSnapshot for str {
    fn trace_snapshot(&self, budget: &mut TraceSnapshotBudget, depth: usize) -> TraceValueSnapshot {
        if !budget.take(depth) {
            return TraceValueSnapshot::truncated(std::any::type_name::<Self>());
        }
        TraceValueSnapshot::leaf(std::any::type_name::<Self>(), self)
    }
}

impl<T: TraceSnapshot + ?Sized> TraceSnapshot for &T {
    trace_pointer_member!();

    fn trace_snapshot(&self, budget: &mut TraceSnapshotBudget, depth: usize) -> TraceValueSnapshot {
        (*self).trace_snapshot(budget, depth)
    }
}

impl<T: TraceSnapshot + ?Sized> TraceSnapshot for Box<T> {
    trace_pointer_member!();

    fn trace_snapshot(&self, budget: &mut TraceSnapshotBudget, depth: usize) -> TraceValueSnapshot {
        T::trace_snapshot(self, budget, depth)
    }
}

impl<T: TraceSnapshot + ?Sized> TraceSnapshot for std::sync::Arc<T> {
    trace_pointer_member!();

    fn trace_snapshot(&self, budget: &mut TraceSnapshotBudget, depth: usize) -> TraceValueSnapshot {
        self.as_ref().trace_snapshot(budget, depth)
    }
}

impl<T: TraceSnapshot + ?Sized> TraceSnapshot for std::rc::Rc<T> {
    trace_pointer_member!();

    fn trace_snapshot(&self, budget: &mut TraceSnapshotBudget, depth: usize) -> TraceValueSnapshot {
        self.as_ref().trace_snapshot(budget, depth)
    }
}

impl<T: TraceSnapshot> TraceSnapshot for Option<T> {
    fn trace_snapshot(&self, budget: &mut TraceSnapshotBudget, depth: usize) -> TraceValueSnapshot {
        if !budget.take(depth) {
            return TraceValueSnapshot::truncated(std::any::type_name::<Self>());
        }
        match self {
            None => TraceValueSnapshot::leaf(std::any::type_name::<Self>(), "None"),
            Some(value) => TraceValueSnapshot {
                type_name: std::any::type_name::<Self>().into(),
                display: "Some".into(),
                children: vec![TraceValueField {
                    name: "0".into(),
                    value: value.trace_snapshot(budget, depth + 1),
                }],
            },
        }
    }
}

impl<T: TraceSnapshot, E: TraceSnapshot> TraceSnapshot for Result<T, E> {
    fn trace_snapshot(&self, budget: &mut TraceSnapshotBudget, depth: usize) -> TraceValueSnapshot {
        if !budget.take(depth) {
            return TraceValueSnapshot::truncated(std::any::type_name::<Self>());
        }
        let (display, value) = match self {
            Ok(value) => ("Ok", value.trace_snapshot(budget, depth + 1)),
            Err(error) => ("Err", error.trace_snapshot(budget, depth + 1)),
        };
        TraceValueSnapshot {
            type_name: std::any::type_name::<Self>().into(),
            display: display.into(),
            children: vec![TraceValueField {
                name: "0".into(),
                value,
            }],
        }
    }
}

impl<T: TraceSnapshot> TraceSnapshot for Vec<T> {
    trace_sequence_member!();

    fn trace_snapshot(&self, budget: &mut TraceSnapshotBudget, depth: usize) -> TraceValueSnapshot {
        snapshot_sequence(
            self.iter(),
            self.len(),
            budget,
            depth,
            std::any::type_name::<Self>(),
        )
    }
}

impl<T: TraceSnapshot> TraceSnapshot for std::collections::VecDeque<T> {
    trace_sequence_member!();

    fn trace_snapshot(&self, budget: &mut TraceSnapshotBudget, depth: usize) -> TraceValueSnapshot {
        snapshot_sequence(
            self.iter(),
            self.len(),
            budget,
            depth,
            std::any::type_name::<Self>(),
        )
    }
}

impl<T: TraceSnapshot> TraceSnapshot for std::collections::LinkedList<T> {
    fn trace_snapshot(&self, budget: &mut TraceSnapshotBudget, depth: usize) -> TraceValueSnapshot {
        snapshot_sequence(
            self.iter(),
            self.len(),
            budget,
            depth,
            std::any::type_name::<Self>(),
        )
    }
}

impl<T: TraceSnapshot + Ord> TraceSnapshot for std::collections::BinaryHeap<T> {
    fn trace_snapshot(&self, budget: &mut TraceSnapshotBudget, depth: usize) -> TraceValueSnapshot {
        snapshot_sequence(
            self.iter(),
            self.len(),
            budget,
            depth,
            std::any::type_name::<Self>(),
        )
    }
}

impl<T: TraceSnapshot, const N: usize> TraceSnapshot for [T; N] {
    trace_sequence_member!();

    fn trace_snapshot(&self, budget: &mut TraceSnapshotBudget, depth: usize) -> TraceValueSnapshot {
        snapshot_sequence(self.iter(), N, budget, depth, std::any::type_name::<Self>())
    }
}

impl<T: TraceSnapshot> TraceSnapshot for [T] {
    trace_sequence_member!();

    fn trace_snapshot(&self, budget: &mut TraceSnapshotBudget, depth: usize) -> TraceValueSnapshot {
        snapshot_sequence(
            self.iter(),
            self.len(),
            budget,
            depth,
            std::any::type_name::<Self>(),
        )
    }
}

fn snapshot_sequence<'a, T: TraceSnapshot + 'a>(
    values: impl Iterator<Item = &'a T>,
    len: usize,
    budget: &mut TraceSnapshotBudget,
    depth: usize,
    type_name: &'static str,
) -> TraceValueSnapshot {
    if !budget.take(depth) {
        return TraceValueSnapshot::truncated(type_name);
    }
    let mut children = Vec::new();
    for (index, value) in values.enumerate() {
        if budget.is_empty() || children.len() >= MAX_TRACE_SNAPSHOT_NODES {
            children.push(TraceValueField {
                name: "…".into(),
                value: TraceValueSnapshot::truncated("remaining values"),
            });
            break;
        }
        children.push(TraceValueField {
            name: index.to_string(),
            value: value.trace_snapshot(budget, depth + 1),
        });
    }
    TraceValueSnapshot {
        type_name: type_name.into(),
        display: format!("{len} items"),
        children,
    }
}

fn snapshot_range<T: TraceSnapshot>(
    start: &T,
    end: &T,
    inclusive: bool,
    budget: &mut TraceSnapshotBudget,
    depth: usize,
    type_name: &'static str,
) -> TraceValueSnapshot {
    if !budget.take(depth) {
        return TraceValueSnapshot::truncated(type_name);
    }
    let start = start.trace_snapshot(budget, depth + 1);
    let end = end.trace_snapshot(budget, depth + 1);
    let operator = if inclusive { "..=" } else { ".." };
    TraceValueSnapshot {
        type_name: type_name.into(),
        display: format!("{}{operator}{}", start.display, end.display),
        children: vec![
            TraceValueField {
                name: "start".into(),
                value: start,
            },
            TraceValueField {
                name: "end".into(),
                value: end,
            },
        ],
    }
}

impl<T: TraceSnapshot> TraceSnapshot for std::ops::Range<T> {
    fn trace_snapshot(&self, budget: &mut TraceSnapshotBudget, depth: usize) -> TraceValueSnapshot {
        snapshot_range(
            &self.start,
            &self.end,
            false,
            budget,
            depth,
            std::any::type_name::<Self>(),
        )
    }
}

impl<T: TraceSnapshot> TraceSnapshot for std::ops::RangeInclusive<T> {
    fn trace_snapshot(&self, budget: &mut TraceSnapshotBudget, depth: usize) -> TraceValueSnapshot {
        snapshot_range(
            self.start(),
            self.end(),
            true,
            budget,
            depth,
            std::any::type_name::<Self>(),
        )
    }
}

impl<T: TraceSnapshot + ToOwned + ?Sized> TraceSnapshot for std::borrow::Cow<'_, T> {
    trace_pointer_member!();

    fn trace_snapshot(&self, budget: &mut TraceSnapshotBudget, depth: usize) -> TraceValueSnapshot {
        self.as_ref().trace_snapshot(budget, depth)
    }
}

fn snapshot_map_entries<'a, K: TraceSnapshot + 'a, V: TraceSnapshot + 'a>(
    entries: impl Iterator<Item = (&'a K, &'a V)>,
    len: usize,
    budget: &mut TraceSnapshotBudget,
    depth: usize,
    type_name: &'static str,
) -> TraceValueSnapshot {
    let mut children = Vec::new();
    for (index, (key, value)) in entries.enumerate() {
        if budget.is_empty() || children.len() >= MAX_TRACE_SNAPSHOT_NODES {
            children.push(TraceValueField {
                name: "…".into(),
                value: TraceValueSnapshot::truncated("remaining entries"),
            });
            break;
        }
        if !budget.take(depth + 1) {
            children.push(TraceValueField {
                name: "…".into(),
                value: TraceValueSnapshot::truncated("remaining entries"),
            });
            break;
        }
        let key = key.trace_snapshot(budget, depth + 2);
        let value = value.trace_snapshot(budget, depth + 2);
        let display = format!("{} → {}", key.display, value.display);
        children.push(TraceValueField {
            name: index.to_string(),
            value: TraceValueSnapshot {
                type_name: "map entry".into(),
                display,
                children: vec![
                    TraceValueField {
                        name: "key".into(),
                        value: key,
                    },
                    TraceValueField {
                        name: "value".into(),
                        value,
                    },
                ],
            },
        });
    }
    TraceValueSnapshot {
        type_name: type_name.into(),
        display: format!("{len} entries"),
        children,
    }
}

impl<K, V, S> TraceSnapshot for std::collections::HashMap<K, V, S>
where
    K: TraceSnapshot + std::hash::Hash + Eq,
    V: TraceSnapshot,
    S: std::hash::BuildHasher,
{
    fn trace_snapshot(&self, budget: &mut TraceSnapshotBudget, depth: usize) -> TraceValueSnapshot {
        if !budget.take(depth) {
            return TraceValueSnapshot::truncated(std::any::type_name::<Self>());
        }
        snapshot_map_entries(
            self.iter(),
            self.len(),
            budget,
            depth,
            std::any::type_name::<Self>(),
        )
    }
}

impl<K: TraceSnapshot + Ord, V: TraceSnapshot> TraceSnapshot for std::collections::BTreeMap<K, V> {
    fn trace_snapshot(&self, budget: &mut TraceSnapshotBudget, depth: usize) -> TraceValueSnapshot {
        if !budget.take(depth) {
            return TraceValueSnapshot::truncated(std::any::type_name::<Self>());
        }
        snapshot_map_entries(
            self.iter(),
            self.len(),
            budget,
            depth,
            std::any::type_name::<Self>(),
        )
    }
}

impl<T, S> TraceSnapshot for std::collections::HashSet<T, S>
where
    T: TraceSnapshot + std::hash::Hash + Eq,
    S: std::hash::BuildHasher,
{
    fn trace_snapshot(&self, budget: &mut TraceSnapshotBudget, depth: usize) -> TraceValueSnapshot {
        snapshot_sequence(
            self.iter(),
            self.len(),
            budget,
            depth,
            std::any::type_name::<Self>(),
        )
    }
}

impl<T: TraceSnapshot + Ord> TraceSnapshot for std::collections::BTreeSet<T> {
    fn trace_snapshot(&self, budget: &mut TraceSnapshotBudget, depth: usize) -> TraceValueSnapshot {
        snapshot_sequence(
            self.iter(),
            self.len(),
            budget,
            depth,
            std::any::type_name::<Self>(),
        )
    }
}

macro_rules! trace_snapshot_tuple {
    ($($type:ident:$index:tt),+ $(,)?) => {
        impl<$($type: TraceSnapshot),+> TraceSnapshot for ($($type,)+) {
            fn trace_member(&self, field: &str, tail: &[&str]) -> Option<TraceValueSnapshot> {
                match field {
                    $(stringify!($index) => self.$index.trace_selected(tail),)+
                    _ => None,
                }
            }

            fn trace_snapshot(
                &self,
                budget: &mut TraceSnapshotBudget,
                depth: usize,
            ) -> TraceValueSnapshot {
                if !budget.take(depth) {
                    return TraceValueSnapshot::truncated(std::any::type_name::<Self>());
                }
                let mut children = Vec::new();
                $(
                    if budget.is_empty() {
                        children.push(TraceValueField {
                            name: "…".into(),
                            value: TraceValueSnapshot::truncated("remaining values"),
                        });
                    } else {
                        children.push(TraceValueField {
                            name: stringify!($index).into(),
                            value: self.$index.trace_snapshot(budget, depth + 1),
                        });
                    }
                )+
                TraceValueSnapshot {
                    type_name: std::any::type_name::<Self>().into(),
                    display: format!("{} values", children.len()),
                    children,
                }
            }
        }
    };
}

trace_snapshot_tuple!(A:0);
trace_snapshot_tuple!(A:0, B:1);
trace_snapshot_tuple!(A:0, B:1, C:2);
trace_snapshot_tuple!(A:0, B:1, C:2, D:3);
trace_snapshot_tuple!(A:0, B:1, C:2, D:3, E:4);
trace_snapshot_tuple!(A:0, B:1, C:2, D:3, E:4, F:5);
trace_snapshot_tuple!(A:0, B:1, C:2, D:3, E:4, F:5, G:6);
trace_snapshot_tuple!(A:0, B:1, C:2, D:3, E:4, F:5, G:6, H:7);
trace_snapshot_tuple!(A:0, B:1, C:2, D:3, E:4, F:5, G:6, H:7, I:8);
trace_snapshot_tuple!(A:0, B:1, C:2, D:3, E:4, F:5, G:6, H:7, I:8, J:9);
trace_snapshot_tuple!(A:0, B:1, C:2, D:3, E:4, F:5, G:6, H:7, I:8, J:9, K:10);
trace_snapshot_tuple!(A:0, B:1, C:2, D:3, E:4, F:5, G:6, H:7, I:8, J:9, K:10, L:11);

thread_local! {
    static ACTIVE_TASK_ID: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
    static TRACE_POLL_DEPTH: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
    static ACTIVE_DEBUG_OBJECT: std::cell::RefCell<Option<DebugObjectInfo>> = const { std::cell::RefCell::new(None) };
}

#[derive(Clone, Debug)]
struct DebugObjectInfo {
    id: u64,
    name: String,
    key: Option<String>,
}

/// Stable identity injected into eligible named structs in a temporary trace build.
/// It deliberately does not affect equality, ordering, hashing, or debug output.
pub struct DebugObjectIdentity {
    id: u64,
    type_name: String,
}

impl DebugObjectIdentity {
    pub fn id(&self) -> u64 {
        self.id
    }

    pub fn new_for_type(type_name: &str) -> Self {
        let identity = Self {
            id: NEXT_DEBUG_OBJECT.fetch_add(1, Ordering::Relaxed).max(1),
            type_name: type_name.to_owned(),
        };
        emit_debug_object_lifecycle(&identity, true);
        identity
    }
}

impl Default for DebugObjectIdentity {
    fn default() -> Self {
        Self::new_for_type("Object")
    }
}

impl Clone for DebugObjectIdentity {
    fn clone(&self) -> Self {
        Self::new_for_type(&self.type_name)
    }
}

impl Drop for DebugObjectIdentity {
    fn drop(&mut self) {
        emit_debug_object_lifecycle(self, false);
    }
}

impl std::fmt::Debug for DebugObjectIdentity {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("DebugObjectIdentity")
    }
}

impl PartialEq for DebugObjectIdentity {
    fn eq(&self, _: &Self) -> bool {
        true
    }
}

impl Eq for DebugObjectIdentity {}

impl PartialOrd for DebugObjectIdentity {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for DebugObjectIdentity {
    fn cmp(&self, _: &Self) -> std::cmp::Ordering {
        std::cmp::Ordering::Equal
    }
}

impl std::hash::Hash for DebugObjectIdentity {
    fn hash<H: std::hash::Hasher>(&self, _: &mut H) {}
}

/// Active debug-object scope for a Rust type method receiver.
pub struct DebugObjectGuard {
    previous: Option<DebugObjectInfo>,
}

impl Drop for DebugObjectGuard {
    fn drop(&mut self) {
        let previous = self.previous.take();
        let _ = ACTIVE_DEBUG_OBJECT.try_with(|active| *active.borrow_mut() = previous);
    }
}

struct DebugObjectScope {
    previous: Option<DebugObjectInfo>,
}

impl DebugObjectScope {
    fn enter(object: Option<DebugObjectInfo>) -> Self {
        let previous = ACTIVE_DEBUG_OBJECT
            .try_with(|active| std::mem::replace(&mut *active.borrow_mut(), object))
            .unwrap_or_default();
        Self { previous }
    }
}

impl Drop for DebugObjectScope {
    fn drop(&mut self) {
        let previous = self.previous.take();
        let _ = ACTIVE_DEBUG_OBJECT.try_with(|active| *active.borrow_mut() = previous);
    }
}

fn emit_debug_object_lifecycle(identity: &DebugObjectIdentity, created: bool) {
    let info = DebugObjectInfo {
        id: identity.id,
        name: format!("{}_{}", identity.type_name, identity.id),
        key: None,
    };
    let _scope = DebugObjectScope::enter(Some(info));
    let _ = emit_event(
        "",
        None,
        0,
        current_task_id(),
        if created {
            "debug_object_created"
        } else {
            "debug_object_destroyed"
        },
        None,
        None,
        None,
        None,
        false,
        None,
        None,
    );
}

/// Marks events emitted while a Rust-backed Blueprint instance method runs.
#[inline(always)]
pub fn enter_debug_object<T: ?Sized>(object: &T) -> DebugObjectGuard {
    let type_name = std::any::type_name::<T>().to_owned();
    let address = object as *const T as *const () as usize;
    let key = (type_name.clone(), address);
    let objects = DEBUG_OBJECTS.get_or_init(|| Mutex::new(std::collections::HashMap::new()));
    let id = objects
        .lock()
        .ok()
        .map(|mut objects| {
            let entry = objects
                .entry(key.clone())
                .or_insert_with(|| NEXT_DEBUG_OBJECT.fetch_add(1, Ordering::Relaxed).max(1));
            *entry
        })
        .unwrap_or(0);
    let type_name = type_name
        .rsplit("::")
        .next()
        .unwrap_or(&type_name)
        .to_owned();
    let name = format!("{type_name}_{id}");
    let info = active_debug_object()
        .filter(|object| object.key.is_some())
        .unwrap_or(DebugObjectInfo {
            id,
            name,
            key: None,
        });
    let previous =
        ACTIVE_DEBUG_OBJECT.with(|active| (*active.borrow_mut()).replace(info));
    DebugObjectGuard { previous }
}

/// Marks a receiver using the identity carried by an instrumented struct.
#[inline(always)]
pub fn enter_debug_object_with_id<T: ?Sized>(id: u64, _object: &T) -> DebugObjectGuard {
    let type_name = std::any::type_name::<T>().to_owned();
    let type_name = type_name
        .rsplit("::")
        .next()
        .unwrap_or(&type_name)
        .to_owned();
    let name = format!("{type_name}_{id}");
    let info = active_debug_object()
        .filter(|object| object.key.is_some())
        .unwrap_or(DebugObjectInfo {
            id,
            name,
            key: None,
        });
    let previous =
        ACTIVE_DEBUG_OBJECT.with(|active| (*active.borrow_mut()).replace(info));
    DebugObjectGuard { previous }
}

/// Binds subsequent trace events to a stable runtime object identity.
#[inline(always)]
pub fn enter_debug_object_named(id: u64, name: impl Into<String>) -> DebugObjectGuard {
    enter_debug_object_keyed(id, name, None)
}

/// Binds subsequent trace events to a stable identity supplied by the caller.
#[inline(always)]
pub fn enter_debug_object_keyed(
    id: u64,
    name: impl Into<String>,
    key: Option<String>,
) -> DebugObjectGuard {
    let info = DebugObjectInfo {
        id,
        name: bounded_debug_object_name(name.into()),
        key,
    };
    let previous =
        ACTIVE_DEBUG_OBJECT.with(|active| (*active.borrow_mut()).replace(info));
    DebugObjectGuard { previous }
}

fn bounded_debug_object_name(name: String) -> String {
    let mut characters = name.chars();
    let bounded = characters.by_ref().take(128).collect::<String>();
    if characters.next().is_some() {
        format!("{bounded}…")
    } else {
        bounded
    }
}

/// Polls an async body with a stable task identity, restoring the previous
/// identity whenever the executor returns Pending.
pub struct TraceFuture<F: Future> {
    future: Pin<Box<F>>,
    task_id: Option<u64>,
    suspended: bool,
}

impl<F: Future> Unpin for TraceFuture<F> {}

pub fn trace_future<F: Future>(future: F) -> TraceFuture<F> {
    TraceFuture {
        future: Box::pin(future),
        task_id: None,
        suspended: false,
    }
}

impl<F: Future> Future for TraceFuture<F> {
    type Output = F::Output;

    fn poll(self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<Self::Output> {
        let this = self.get_mut();
        let task_id = *this
            .task_id
            .get_or_insert_with(|| active_task_id().unwrap_or_else(allocate_task_id));
        let _scope = TaskScope::enter(task_id);
        let _object_scope = DebugObjectScope::enter(current_context_debug_object(task_id));
        let is_outer_poll = TRACE_POLL_DEPTH.with(|depth| depth.get() == 0);
        let _poll_scope = TracePollScope::enter();
        if let Some((function_id, call_id)) = (this.suspended && is_outer_poll)
            .then(|| current_context(task_id)).flatten()
        {
            emit(&function_id, None, call_id, task_id, "await_resume", None);
        }
        let result = this.future.as_mut().poll(context);
        this.suspended = result.is_pending();
        result
    }
}

struct TracePollScope;

impl TracePollScope {
    fn enter() -> Self {
        TRACE_POLL_DEPTH.with(|depth| depth.set(depth.get().saturating_add(1)));
        Self
    }
}

impl Drop for TracePollScope {
    fn drop(&mut self) {
        TRACE_POLL_DEPTH.with(|depth| depth.set(depth.get().saturating_sub(1)));
    }
}

struct TaskScope {
    previous: u64,
    task_id: u64,
    thread_key: u64,
    shared: bool,
}

impl TaskScope {
    fn enter(task_id: u64) -> Self {
        let previous = ACTIVE_TASK_ID.with(|active| active.replace(task_id));
        let thread_key = current_thread_key();
        let shared = push_active_task(task_id, thread_key);
        Self {
            previous,
            task_id,
            thread_key,
            shared,
        }
    }
}

impl Drop for TaskScope {
    fn drop(&mut self) {
        if self.shared {
            pop_active_task(self.task_id, self.thread_key);
        }
        ACTIVE_TASK_ID.with(|active| active.set(self.previous));
    }
}

#[derive(Clone, Copy)]
enum GuardKind {
    Function,
    Node(u64),
}

// Nested calls can stop at a graph breakpoint while their caller's timer
// is running. Keep the accumulated wait with the task across async polls.
#[derive(Default)]
struct TaskTiming {
    nodes: usize,
    waited: Duration,
}

static NODE_TIMINGS: Mutex<std::collections::BTreeMap<u64, TaskTiming>> =
    Mutex::new(std::collections::BTreeMap::new());

fn start_node_timer(task_id: u64) -> Duration {
    let mut tasks = NODE_TIMINGS.lock().unwrap_or_else(|err| err.into_inner());
    let timing = tasks.entry(task_id).or_default();
    timing.nodes += 1;
    timing.waited
}

fn record_graph_wait(task_id: u64, duration: Duration) {
    let mut tasks = NODE_TIMINGS.lock().unwrap_or_else(|err| err.into_inner());
    if let Some(timing) = tasks.get_mut(&task_id) {
        timing.waited = timing.waited.saturating_add(duration);
    }
}

fn finish_node_timer(task_id: u64, baseline: Duration, elapsed: Duration) -> Duration {
    let mut tasks = NODE_TIMINGS.lock().unwrap_or_else(|err| err.into_inner());
    let Some(timing) = tasks.get_mut(&task_id) else {
        return elapsed;
    };
    let waited = timing.waited.saturating_sub(baseline);
    timing.nodes -= 1;
    if timing.nodes == 0 {
        tasks.remove(&task_id);
    }
    elapsed.saturating_sub(waited)
}

pub struct Guard {
    function_id: String,
    call_id: u64,
    task_id: u64,
    kind: GuardKind,
    started_at: Instant,
    wait_baseline: Duration,
    active: bool,
}

impl Guard {
    pub fn call_id(&self) -> u64 {
        self.call_id
    }

    pub fn task_id(&self) -> u64 {
        self.task_id
    }

    pub fn finish(mut self) {
        self.close();
    }

    fn close(&mut self) {
        if !self.active {
            return;
        }
        self.active = false;
        match self.kind {
            GuardKind::Function => {
                emit(
                    &self.function_id,
                    None,
                    self.call_id,
                    self.task_id,
                    "function_exit",
                    None,
                );
                pop_context(self.task_id, self.call_id);
            }
            GuardKind::Node(node_id) => {
                let elapsed =
                    finish_node_timer(self.task_id, self.wait_baseline, self.started_at.elapsed());
                emit_node_exit(
                    &self.function_id,
                    node_id,
                    self.call_id,
                    self.task_id,
                    elapsed.as_micros().min(u64::MAX as u128) as u64,
                );
                pop_context(self.task_id, self.call_id);
            }
        }
    }
}

impl Drop for Guard {
    fn drop(&mut self) {
        self.close();
    }
}

pub fn install_panic_hook() {
    PANIC_HOOK.call_once(|| {
        let previous = panic::take_hook();
        panic::set_hook(Box::new(move |information| {
            let task_id = current_task_id();
            if let Some((function, call_id)) = current_context(task_id) {
                emit(&function, None, call_id, task_id, "error", Some("panic"));
            }
            previous(information);
        }));
    });
}

pub fn enter_function(function_id: &str) -> Guard {
    let call_id = allocate_call_id();
    let task_id = current_task_id();
    let object = active_debug_object().or_else(|| current_context_debug_object(task_id));
    push_context(task_id, function_id, call_id, object.as_ref());
    emit(function_id, None, call_id, task_id, "function_enter", None);
    Guard {
        function_id: function_id.to_owned(),
        call_id,
        task_id,
        kind: GuardKind::Function,
        wait_baseline: Duration::ZERO,
        started_at: Instant::now(),
        active: true,
    }
}

#[inline(always)]
pub fn enter_node_guard(function_id: &str, node_id: u64, call_id: u64, task_id: u64) -> Guard {
    let object = active_debug_object().or_else(|| current_context_debug_object(task_id));
    push_context(task_id, function_id, call_id, object.as_ref());
    let runtime_breakpoint = std::env::var_os("RUST_BLUEPRINT_TRACE_GRAPH_BREAKPOINTS")
        .zip(std::env::var_os("RUST_BLUEPRINT_TRACE_GRAPH_RESUME"))
        .and_then(|(breakpoints, resume)| {
            runtime_graph_breakpoint_scoped(
                &std::path::PathBuf::from(breakpoints),
                &std::path::PathBuf::from(resume),
                function_id,
                node_id,
                call_id,
                task_id,
                object.as_ref(),
                runtime_debug_object_filter(),
            )
        });
    let gate_id = emit_node_enter(function_id, node_id, call_id, task_id);
    if let (Some(resume_path), Some(gate_id)) = (runtime_breakpoint, gate_id) {
        let waiting = Instant::now();
        wait_for_runtime_graph_resume(&resume_path, gate_id);
        record_graph_wait(task_id, waiting.elapsed());
    }
    Guard {
        function_id: function_id.to_owned(),
        call_id,
        task_id,
        kind: GuardKind::Node(node_id),
        wait_baseline: start_node_timer(task_id),
        started_at: Instant::now(),
        active: true,
    }
}

#[cfg(test)]
fn runtime_graph_breakpoint(
    breakpoint_path: &std::path::Path,
    resume_path: &std::path::Path,
    function_id: &str,
    node_id: u64,
    call_id: u64,
    debug_object: Option<&DebugObjectInfo>,
    selected_debug_object: Option<u64>,
) -> Option<std::path::PathBuf> {
    runtime_graph_breakpoint_inner(
        breakpoint_path,
        resume_path,
        function_id,
        node_id,
        call_id,
        None,
        debug_object,
        selected_debug_object,
    )
}

#[expect(clippy::too_many_arguments, reason = "Keeps the generated breakpoint call signature stable")]
fn runtime_graph_breakpoint_scoped(
    breakpoint_path: &std::path::Path,
    resume_path: &std::path::Path,
    function_id: &str,
    node_id: u64,
    call_id: u64,
    task_id: u64,
    debug_object: Option<&DebugObjectInfo>,
    selected_debug_object: Option<u64>,
) -> Option<std::path::PathBuf> {
    runtime_graph_breakpoint_inner(
        breakpoint_path,
        resume_path,
        function_id,
        node_id,
        call_id,
        Some(task_id),
        debug_object,
        selected_debug_object,
    )
}

#[expect(clippy::too_many_arguments, reason = "Keeps the generated breakpoint call signature stable")]
fn runtime_graph_breakpoint_inner(
    breakpoint_path: &std::path::Path,
    resume_path: &std::path::Path,
    function_id: &str,
    node_id: u64,
    call_id: u64,
    task_id: Option<u64>,
    debug_object: Option<&DebugObjectInfo>,
    selected_debug_object: Option<u64>,
) -> Option<std::path::PathBuf> {
    let breakpoints = fs::read_to_string(breakpoint_path).ok()?;
    let target = format!("{function_id}\t{node_id}");
    let scoped_target = format!("{target}\t{call_id}");
    if !breakpoints.lines().any(|line| {
        if line == target || line == scoped_target {
            return true;
        }
        let mut columns = line.split('\t');
        let Some(function) = columns.next() else {
            return false;
        };
        let Some(node) = columns.next() else {
            return false;
        };
        let Some(scoped_call_id) = columns.next().and_then(|value| value.parse::<u64>().ok())
        else {
            return false;
        };
        let Some(scoped_task_id) = columns.next().and_then(|value| value.parse::<u64>().ok())
        else {
            return false;
        };
        function == function_id
            && node.parse::<u64>().ok() == Some(node_id)
            && (scoped_call_id == 0 || scoped_call_id == call_id)
            && task_id == Some(scoped_task_id)
    }) {
        return None;
    }
    if selected_debug_object
        .is_some_and(|selected| debug_object.is_none_or(|object| object.id != selected))
    {
        return None;
    }
    Some(resume_path.to_owned())
}

fn runtime_debug_object_filter() -> Option<u64> {
    let filter_path = std::env::var_os("RUST_BLUEPRINT_TRACE_DEBUG_OBJECT")?;
    fs::read_to_string(filter_path).ok()?.trim().parse().ok()
}

fn wait_for_runtime_graph_resume(path: &std::path::Path, gate_id: u64) {
    loop {
        if fs::read_to_string(path)
            .ok()
            .is_some_and(|value| value.lines().any(|line| line.trim() == gate_id.to_string()))
        {
            return;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn emit_node_enter(function_id: &str, node_id: u64, call_id: u64, task_id: u64) -> Option<u64> {
    emit_event(
        function_id,
        Some(node_id),
        call_id,
        task_id,
        "node_enter",
        None,
        None,
        None,
        None,
        false,
        None,
        None,
    )
}

pub fn branch(function_id: &str, node_id: u64, call_id: u64, condition: bool) -> bool {
    emit(
        function_id,
        Some(node_id),
        call_id,
        current_task_id(),
        "branch",
        Some(if condition { "true" } else { "false" }),
    );
    condition
}

pub fn branch_arm(function_id: &str, node_id: u64, call_id: u64, arm: usize) {
    emit(
        function_id,
        Some(node_id),
        call_id,
        current_task_id(),
        "branch",
        Some(&format!("arm:{arm}")),
    );
}

pub fn watch_value<T: std::fmt::Display>(
    function_id: &str,
    node_id: Option<u64>,
    call_id: u64,
    name: &str,
    value: T,
) {
    let mut output = WatchBuffer::default();
    let _ = std::fmt::write(&mut output, format_args!("{value}"));
    let value = output.finish();
    let snapshot = TraceValueSnapshot::leaf(std::any::type_name::<T>(), value.clone());
    emit_watch(
        function_id,
        node_id,
        call_id,
        name,
        &value,
        false,
        Some(&snapshot),
    );
}

pub fn watch_debug<T: std::fmt::Debug>(
    function_id: &str,
    node_id: Option<u64>,
    call_id: u64,
    name: &str,
    value: &T,
) {
    let mut output = WatchBuffer::default();
    let _ = std::fmt::write(&mut output, format_args!("{value:?}"));
    let value = output.finish();
    let snapshot = TraceValueSnapshot::leaf(std::any::type_name::<T>(), value.clone());
    emit_watch(
        function_id,
        node_id,
        call_id,
        name,
        &value,
        false,
        Some(&snapshot),
    );
}

fn watch_preview(snapshot: &TraceValueSnapshot) -> String {
    use std::fmt::Write as _;
    if snapshot.children.is_empty() || snapshot.children[0].name.parse::<usize>().is_ok() {
        return snapshot.display.clone();
    }
    // Only read already captured fields. Calling user Debug here could have side effects.
    let mut preview = WatchBuffer::default();
    let _ = write!(preview, "{} {{ ", snapshot.display);
    for (index, field) in snapshot.children.iter().enumerate() {
        if index > 0 {
            let _ = preview.write_str(", ");
        }
        if index == 5 {
            let _ = preview.write_str("…");
            break;
        }
        let _ = write!(preview, "{}: {}", field.name, field.value.display);
    }
    let _ = preview.write_str(" }");
    preview.finish()
}

pub fn watch_typed<T: TraceSnapshot>(
    function_id: &str,
    node_id: Option<u64>,
    call_id: u64,
    name: &str,
    value: &T,
) {
    let mut budget = TraceSnapshotBudget::default();
    let snapshot = value.trace_snapshot(&mut budget, 0);
    let display = watch_preview(&snapshot);
    emit_watch(
        function_id,
        node_id,
        call_id,
        name,
        &display,
        false,
        Some(&snapshot),
    );
}

pub fn snapshot_index(snapshot: Option<TraceValueSnapshot>) -> Option<usize> {
    let value = snapshot?;
    if value.type_name != "usize" {
        return None;
    }
    value.display.parse().ok()
}

pub fn watch_selected_path(
    function_id: &str,
    node_id: Option<u64>,
    call_id: u64,
    name: &str,
    selected: Option<TraceValueSnapshot>,
) {
    let snapshot = selected.unwrap_or_else(|| {
        TraceValueSnapshot::leaf("<unavailable>", "<field unavailable in snapshot>")
    });
    emit_watch(
        function_id,
        node_id,
        call_id,
        name,
        &watch_preview(&snapshot),
        snapshot.type_name == "redacted",
        Some(&snapshot),
    );
}

pub fn watch_opaque<T: ?Sized>(
    function_id: &str,
    node_id: Option<u64>,
    call_id: u64,
    name: &str,
    value: &T,
) {
    let snapshot = TraceValueSnapshot::leaf(std::any::type_name_of_val(value), "<opaque>");
    emit_watch(
        function_id,
        node_id,
        call_id,
        name,
        &snapshot.display,
        false,
        Some(&snapshot),
    );
}

pub fn watch_redacted(function_id: &str, node_id: Option<u64>, call_id: u64, name: &str) {
    emit_watch(
        function_id,
        node_id,
        call_id,
        name,
        "[redacted]",
        true,
        None,
    );
}

struct WatchBuffer {
    value: String,
    remaining: usize,
    truncated: bool,
}

impl WatchBuffer {
    fn finish(mut self) -> String {
        if self.truncated {
            self.value.push('…');
        }
        self.value
    }
}

impl std::fmt::Write for WatchBuffer {
    fn write_str(&mut self, text: &str) -> std::fmt::Result {
        if self.remaining == 0 {
            self.truncated |= !text.is_empty();
            return Ok(());
        }
        let mut characters = text.chars();
        for _ in 0..self.remaining {
            let Some(character) = characters.next() else {
                return Ok(());
            };
            self.value.push(character);
            self.remaining -= 1;
        }
        self.truncated |= characters.next().is_some();
        Ok(())
    }
}

impl Default for WatchBuffer {
    fn default() -> Self {
        Self {
            value: String::with_capacity(MAX_WATCH_VALUE_CHARS + 1),
            remaining: MAX_WATCH_VALUE_CHARS,
            truncated: false,
        }
    }
}

// Resolve the typed implementation only where the receiver supports a
// snapshot. Unconstrained generic methods keep their original trait bounds.
pub struct ReceiverSnapshot<'a, T: ?Sized>(pub &'a T);

// Prefer a complete snapshot. Generic methods can still inspect concrete
// fields without requiring every parameter to implement TraceSnapshot.
pub trait PartialReceiver {
    fn partial_field(&self, field: &str, tail: &[&str]) -> Option<TraceValueSnapshot>;
}

pub trait SelectReceiver {
    fn selected_field(self, path: &[&str]) -> Option<TraceValueSnapshot>;
}

impl<T: TraceSnapshot + ?Sized> SelectReceiver for &&&ReceiverSnapshot<'_, T> {
    fn selected_field(self, path: &[&str]) -> Option<TraceValueSnapshot> {
        self.0.trace_selected(path)
    }
}

impl<T: PartialReceiver + ?Sized> SelectReceiver for &&ReceiverSnapshot<'_, T> {
    fn selected_field(self, path: &[&str]) -> Option<TraceValueSnapshot> {
        let (field, tail) = path.split_first()?;
        self.0.partial_field(field, tail)
    }
}

impl<T: ?Sized> SelectReceiver for &ReceiverSnapshot<'_, T> {
    fn selected_field(self, _: &[&str]) -> Option<TraceValueSnapshot> {
        None
    }
}

// Only generated for fields whose type parameter already has a 'static bound.
// Downcast the entire vector so indexed reads retain the normal snapshot budget.
pub fn inspect_static_vector(
    field: &dyn std::any::Any,
    path: &[&str],
) -> Option<TraceValueSnapshot> {
    macro_rules! try_elements {
        ($($ty:ty),*) => {
            $(if let Some(values) = field.downcast_ref::<Vec<$ty>>() {
                return values.trace_selected(path);
            })*
        };
    }
    try_elements!(
        (),
        bool,
        char,
        i8,
        i16,
        i32,
        i64,
        i128,
        isize,
        u8,
        u16,
        u32,
        u64,
        u128,
        usize,
        f32,
        f64,
        String,
        &'static str
    );
    None
}

// Resolve the actual field type, even when a local type shadows Vec.
pub trait InspectField {
    fn inspect_field(self, path: &[&str]) -> Option<TraceValueSnapshot>;
}

impl<T: TraceSnapshot + ?Sized> InspectField for &&&ReceiverSnapshot<'_, T> {
    fn inspect_field(self, path: &[&str]) -> Option<TraceValueSnapshot> {
        self.0.trace_selected(path)
    }
}

impl<T> InspectField for &&ReceiverSnapshot<'_, Vec<T>> {
    fn inspect_field(self, path: &[&str]) -> Option<TraceValueSnapshot> {
        match path {
            [] => Some(TraceValueSnapshot::leaf(
                std::any::type_name::<Vec<T>>(),
                format!("{} items", self.0.len()),
            )),
            [index] => {
                let index = index
                    .strip_prefix('[')?
                    .strip_suffix(']')?
                    .parse::<usize>()
                    .ok()?;
                self.0.get(index)?;
                Some(TraceValueSnapshot::leaf(
                    std::any::type_name::<T>(),
                    "<opaque>",
                ))
            }
            _ => None,
        }
    }
}

impl<T: ?Sized> InspectField for &ReceiverSnapshot<'_, T> {
    fn inspect_field(self, path: &[&str]) -> Option<TraceValueSnapshot> {
        path.is_empty()
            .then(|| TraceValueSnapshot::leaf(std::any::type_name::<T>(), "<opaque>"))
    }
}

pub trait CaptureReceiver {
    fn capture_receiver(self, function_id: &str, call_id: u64);
}

impl<T: TraceSnapshot + ?Sized> CaptureReceiver for &ReceiverSnapshot<'_, T> {
    fn capture_receiver(self, function_id: &str, call_id: u64) {
        let snapshot = self
            .0
            .trace_snapshot(&mut TraceSnapshotBudget::default(), 0);
        let _ = emit_event(
            function_id,
            None,
            call_id,
            current_task_id(),
            "debug_object_snapshot",
            None,
            None,
            None,
            None,
            false,
            None,
            Some(&snapshot.to_json()),
        );
    }
}

impl<T: ?Sized> CaptureReceiver for &&ReceiverSnapshot<'_, T> {
    fn capture_receiver(self, _: &str, _: u64) {}
}

fn emit_watch(
    function_id: &str,
    node_id: Option<u64>,
    call_id: u64,
    name: &str,
    value: &str,
    redacted: bool,
    snapshot: Option<&TraceValueSnapshot>,
) {
    let _ = emit_event(
        function_id,
        node_id,
        call_id,
        current_task_id(),
        "watch",
        None,
        Some(name),
        Some(value),
        snapshot.map(TraceValueSnapshot::to_json).as_deref(),
        redacted,
        None,
        None,
    );
}

fn emit(
    function_id: &str,
    node_id: Option<u64>,
    call_id: u64,
    task_id: u64,
    kind: &str,
    value: Option<&str>,
) {
    let _ = emit_event(
        function_id,
        node_id,
        call_id,
        task_id,
        kind,
        value,
        None,
        None,
        None,
        false,
        None,
        None,
    );
}

fn emit_node_exit(
    function_id: &str,
    node_id: u64,
    call_id: u64,
    task_id: u64,
    duration_micros: u64,
) {
    let _ = emit_event(
        function_id,
        Some(node_id),
        call_id,
        task_id,
        "node_exit",
        None,
        None,
        None,
        None,
        false,
        Some(duration_micros),
        None,
    );
}

#[allow(clippy::too_many_arguments)]
fn emit_event(
    function_id: &str,
    node_id: Option<u64>,
    call_id: u64,
    task_id: u64,
    kind: &str,
    value: Option<&str>,
    name: Option<&str>,
    watch_value: Option<&str>,
    snapshot: Option<&str>,
    redacted: bool,
    duration_micros: Option<u64>,
    debug_object_snapshot: Option<&str>,
) -> Option<u64> {
    let path = std::env::var_os("RUST_BLUEPRINT_TRACE_EVENTS")?;
    let path = std::path::PathBuf::from(path);
    let debug_object =
        active_debug_object().or_else(|| context_debug_object_for_call(task_id, call_id));
    let _lock = trace_lock(&path)?;
    let sequence = increment_counter(&path.with_extension("sequence"));
    let kind = match kind {
        "branch" => format!(
            "\"type\":\"branch\",\"arm\":{}",
            json_string(value.unwrap_or(""))
        ),
        "error" => format!(
            "\"type\":\"error\",\"message\":{}",
            json_string(value.unwrap_or("panic"))
        ),
        "watch" => format!(
            "\"type\":\"watch\",\"name\":{},\"value\":{},\"redacted\":{redacted},\"snapshot\":{}",
            json_string(&limit_watch_name(name.unwrap_or(""))),
            json_string(watch_value.unwrap_or("")),
            snapshot.unwrap_or("null"),
        ),
        "node_exit" => format!(
            "\"type\":\"node_exit\",\"duration_micros\":{}",
            duration_micros.unwrap_or_default()
        ),
        name => format!("\"type\":\"{name}\""),
    };
    let node = node_id.map_or_else(|| "null".to_owned(), |id| id.to_string());
    let debug_object_id = debug_object
        .as_ref()
        .map_or_else(|| "null".to_owned(), |object| object.id.to_string());
    let debug_object_name = debug_object
        .as_ref()
        .map_or_else(|| "null".to_owned(), |object| json_string(&object.name));
    let debug_object_key = debug_object
        .as_ref()
        .and_then(|object| object.key.as_deref())
        .map_or_else(|| "null".to_owned(), json_string);
    let debug_object_snapshot = debug_object_snapshot.unwrap_or("null");
    let line = format!(
        "{{\"build_id\":{},\"sequence\":{sequence},\"function_id\":{},\"node_id\":{node},\"call_id\":{call_id},\"task_id\":{task_id},\"debug_object_id\":{debug_object_id},\"debug_object_name\":{debug_object_name},\"debug_object_key\":{debug_object_key},\"debug_object_snapshot\":{debug_object_snapshot},\"kind\":{{{kind}}}}}\n",
        json_string(BUILD_ID),
        json_string(function_id),
    );
    if fs::metadata(&path).is_ok_and(|metadata| metadata.len() >= MAX_EVENT_FILE_BYTES) {
        let _ = OpenOptions::new().write(true).truncate(true).open(&path)
            .and_then(|file| file.sync_data());
    }
    let Ok(mut file) = OpenOptions::new().create(true).append(true).open(path) else {
        return None;
    };
    file.write_all(line.as_bytes()).ok().map(|()| sequence)
}

fn limit_watch_name(name: &str) -> String {
    let mut value = name.chars().take(MAX_WATCH_NAME_CHARS).collect::<String>();
    if name.chars().count() > MAX_WATCH_NAME_CHARS {
        value.push('…');
    }
    value
}

struct TraceLock {
    path: std::path::PathBuf,
    file: Option<std::fs::File>,
}

impl Drop for TraceLock {
    fn drop(&mut self) {
        self.file.take();
        let _ = fs::remove_file(&self.path);
    }
}

fn trace_lock(events_path: &std::path::Path) -> Option<TraceLock> {
    let path = events_path.with_extension("lock");
    for attempt in 0..10_000 {
        match OpenOptions::new().write(true).create_new(true).open(&path) {
            Ok(file) => {
                return Some(TraceLock {
                    path,
                    file: Some(file),
                });
            }
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                std::thread::sleep(Duration::from_millis(1));
            }
            // Windows can briefly deny CREATE_NEW while the previous owner
            // deletes the lock. Dropping a NodeEnter here also skips its stop.
            #[cfg(windows)]
            Err(error) if attempt < 32 && matches!(error.raw_os_error(), Some(5 | 32 | 303)) => {
                std::thread::sleep(Duration::from_millis(1));
            }
            Err(_) => return None,
        }
    }
    None
}

fn allocate_call_id() -> u64 {
    let Some(events_path) = std::env::var_os("RUST_BLUEPRINT_TRACE_EVENTS") else {
        return NEXT_CALL.fetch_add(1, Ordering::Relaxed);
    };
    let events_path = std::path::PathBuf::from(events_path);
    let Some(_lock) = trace_lock(&events_path) else {
        return NEXT_CALL.fetch_add(1, Ordering::Relaxed);
    };
    increment_counter(&events_path.with_extension("call-id"))
}

fn increment_counter(path: &std::path::Path) -> u64 {
    let mut current = String::new();
    if let Ok(mut file) = std::fs::File::open(path) {
        let _ = file.read_to_string(&mut current);
    }
    let next = current
        .trim()
        .parse::<u64>()
        .unwrap_or_default()
        .saturating_add(1);
    if let Ok(mut file) = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .open(path)
    {
        let _ = write!(file, "{next}");
    }
    next
}

fn current_task_id() -> u64 {
    active_task_id().unwrap_or_else(current_thread_key)
}

fn active_task_id() -> Option<u64> {
    ACTIVE_TASK_ID
        .try_with(|active| active.get())
        .ok()
        .filter(|task_id| *task_id > 0)
        .or_else(shared_active_task)
}

fn allocate_task_id() -> u64 {
    let Some(events_path) = std::env::var_os("RUST_BLUEPRINT_TRACE_EVENTS") else {
        return NEXT_TASK.fetch_add(1, Ordering::Relaxed);
    };
    let events_path = std::path::PathBuf::from(events_path);
    let Some(_lock) = trace_lock(&events_path) else {
        return NEXT_TASK.fetch_add(1, Ordering::Relaxed);
    };
    increment_counter(&events_path.with_extension("task-id"))
}

fn current_thread_key() -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    std::thread::current().id().hash(&mut hasher);
    hasher.finish().max(1)
}

fn active_task_path(events_path: &std::path::Path, thread_key: u64) -> std::path::PathBuf {
    events_path.with_extension(format!("active-task-{}-{thread_key}", std::process::id()))
}

fn shared_active_task() -> Option<u64> {
    let events_path = std::env::var_os("RUST_BLUEPRINT_TRACE_EVENTS")?;
    let events_path = std::path::PathBuf::from(events_path);
    let _lock = trace_lock(&events_path)?;
    fs::read_to_string(active_task_path(&events_path, current_thread_key()))
        .ok()?
        .lines()
        .last()?
        .parse()
        .ok()
}

fn push_active_task(task_id: u64, thread_key: u64) -> bool {
    let Some(events_path) = std::env::var_os("RUST_BLUEPRINT_TRACE_EVENTS") else {
        return false;
    };
    let events_path = std::path::PathBuf::from(events_path);
    let Some(_lock) = trace_lock(&events_path) else {
        return false;
    };
    let path = active_task_path(&events_path, thread_key);
    let mut content = fs::read_to_string(&path).unwrap_or_default();
    if !content.is_empty() && !content.ends_with('\n') {
        content.push('\n');
    }
    content.push_str(&format!("{task_id}\n"));
    fs::write(path, content).is_ok()
}

fn pop_active_task(task_id: u64, thread_key: u64) {
    let Some(events_path) = std::env::var_os("RUST_BLUEPRINT_TRACE_EVENTS") else {
        return;
    };
    let events_path = std::path::PathBuf::from(events_path);
    let Some(_lock) = trace_lock(&events_path) else {
        return;
    };
    let path = active_task_path(&events_path, thread_key);
    let mut entries = fs::read_to_string(&path)
        .unwrap_or_default()
        .lines()
        .map(str::to_owned)
        .collect::<Vec<_>>();
    if let Some(index) = entries
        .iter()
        .rposition(|entry| entry.parse::<u64>().ok() == Some(task_id))
    {
        entries.remove(index);
    }
    if entries.is_empty() {
        let _ = fs::remove_file(path);
    } else {
        let _ = fs::write(path, format!("{}\n", entries.join("\n")));
    }
}

fn context_path(events_path: &std::path::Path, task_id: u64) -> std::path::PathBuf {
    events_path.with_extension(format!("context-{task_id}"))
}

fn push_context(task_id: u64, function_id: &str, call_id: u64, object: Option<&DebugObjectInfo>) {
    let Some(events_path) = std::env::var_os("RUST_BLUEPRINT_TRACE_EVENTS") else {
        return;
    };
    let events_path = std::path::PathBuf::from(events_path);
    let Some(_lock) = trace_lock(&events_path) else {
        return;
    };
    let mut content = String::new();
    let path = context_path(&events_path, task_id);
    if let Ok(mut file) = std::fs::File::open(&path) {
        let _ = file.read_to_string(&mut content);
    }
    let (object_id, object_name, object_key) = object.map_or((0, "", ""), |object| {
        (
            object.id,
            object.name.as_str(),
            object.key.as_deref().unwrap_or(""),
        )
    });
    content.push_str(&format!(
        "{call_id}\t{function_id}\t{object_id}\t{object_name}\t{object_key}\n"
    ));
    let _ = fs::write(path, content);
}

fn pop_context(task_id: u64, call_id: u64) {
    let Some(events_path) = std::env::var_os("RUST_BLUEPRINT_TRACE_EVENTS") else {
        return;
    };
    let events_path = std::path::PathBuf::from(events_path);
    let Some(_lock) = trace_lock(&events_path) else {
        return;
    };
    let path = context_path(&events_path, task_id);
    let mut content = String::new();
    if let Ok(mut file) = std::fs::File::open(&path) {
        let _ = file.read_to_string(&mut content);
    }
    let mut entries = content.lines().map(str::to_owned).collect::<Vec<_>>();
    if let Some(index) = entries.iter().rposition(|line| {
        line.split_once('\t')
            .and_then(|(active, _)| active.parse::<u64>().ok())
            == Some(call_id)
    }) {
        entries.remove(index);
    }
    if entries.is_empty() {
        let _ = fs::remove_file(path);
    } else {
        let _ = fs::write(path, format!("{}\n", entries.join("\n")));
    }
}

fn current_context(task_id: u64) -> Option<(String, u64)> {
    let events_path = std::env::var_os("RUST_BLUEPRINT_TRACE_EVENTS")?;
    let events_path = std::path::PathBuf::from(events_path);
    let _lock = trace_lock(&events_path)?;
    let content = fs::read_to_string(context_path(&events_path, task_id)).ok()?;
    let mut columns = content.lines().last()?.split('\t');
    let call_id = columns.next()?.parse().ok()?;
    let function_id = columns.next()?;
    Some((function_id.to_owned(), call_id))
}

fn active_debug_object() -> Option<DebugObjectInfo> {
    ACTIVE_DEBUG_OBJECT
        .try_with(|active| active.borrow().clone())
        .ok()
        .flatten()
}

fn current_context_debug_object(task_id: u64) -> Option<DebugObjectInfo> {
    let events_path = std::env::var_os("RUST_BLUEPRINT_TRACE_EVENTS")?;
    let events_path = std::path::PathBuf::from(events_path);
    let _lock = trace_lock(&events_path)?;
    let content = fs::read_to_string(context_path(&events_path, task_id)).ok()?;
    let mut columns = content.lines().last()?.split('\t');
    let _call_id = columns.next()?;
    let _function_id = columns.next()?;
    let id = columns.next()?.parse::<u64>().ok()?;
    let name = columns.next()?.to_owned();
    let key = columns
        .next()
        .filter(|key| !key.is_empty())
        .map(str::to_owned);
    (id != 0).then_some(DebugObjectInfo { id, name, key })
}

fn context_debug_object_for_call(task_id: u64, call_id: u64) -> Option<DebugObjectInfo> {
    let events_path = std::env::var_os("RUST_BLUEPRINT_TRACE_EVENTS")?;
    let events_path = std::path::PathBuf::from(events_path);
    let _lock = trace_lock(&events_path)?;
    let content = fs::read_to_string(context_path(&events_path, task_id)).ok()?;
    content.lines().rev().find_map(|line| {
        let mut columns = line.split('\t');
        let active_call = columns.next()?.parse::<u64>().ok()?;
        if active_call != call_id {
            return None;
        }
        let _function_id = columns.next()?;
        let id = columns.next()?.parse::<u64>().ok()?;
        let name = columns.next()?.to_owned();
        let key = columns
            .next()
            .filter(|key| !key.is_empty())
            .map(str::to_owned);
        (id != 0).then_some(DebugObjectInfo { id, name, key })
    })
}

fn json_string(value: &str) -> String {
    let mut escaped = String::with_capacity(value.len() + 2);
    escaped.push('"');
    for character in value.chars() {
        match character {
            '"' => escaped.push_str("\\\""),
            '\\' => escaped.push_str("\\\\"),
            '\n' => escaped.push_str("\\n"),
            '\r' => escaped.push_str("\\r"),
            '\t' => escaped.push_str("\\t"),
            character if character.is_control() => {
                use std::fmt::Write as _;
                let _ = write!(escaped, "\\u{:04x}", character as u32);
            }
            character => escaped.push(character),
        }
    }
    escaped.push('"');
    escaped
}

#[cfg(test)]
mod watch_tests {
    use super::*;

    #[test]
    fn selected_paths_skip_unrelated_elements_and_preserve_snapshot_values() -> anyhow::Result<()> {
        let mut rows = [0_i32; 320];
        rows[300] = 71;
        let selected = rows.trace_selected(&["[300]"]).ok_or_else(|| anyhow::anyhow!("Missing selected trace value"))?;
        rows[300] = 89;
        assert_eq!(selected.display, "71");
        let slice: &[i32] = &rows;
        let borrowed = std::borrow::Cow::Borrowed(slice);
        let queue = std::collections::VecDeque::from(rows);
        let values = std::rc::Rc::new((Box::new(borrowed), std::sync::Arc::new(queue)));
        for field in ["0", "1"] {
            assert_eq!(
                values.trace_selected(&[field, "[300]"]).ok_or_else(|| anyhow::anyhow!("Missing selected trace value"))?.display,
                "89"
            );
            assert!(values.trace_selected(&[field, "[320]"]).is_none());
        }
        // Numeric map keys are not positional indices.
        let map = std::collections::BTreeMap::from([(5_i32, 90_i32)]);
        assert!(map.trace_selected(&["[0]"]).is_none());
        Ok(())
    }

    #[test]
    fn watch_snapshots_cover_unsized_boxes_cow_and_tuples() {
        let bytes: Box<[u8]> = Box::new([1, 2]);
        let number = std::borrow::Cow::Borrowed(&42_i32);
        let values = (bytes, number, (), 3, 4, 5, 6, 7, 8, 9, 10, 11);
        let snapshot = values.trace_snapshot(&mut TraceSnapshotBudget::default(), 0);
        assert_eq!(snapshot.children.len(), 12);
        assert_eq!(snapshot.children[0].value.children.len(), 2);
        assert_eq!(snapshot.children[1].value.display, "42");
        assert_eq!(snapshot.children[2].value.display, "()");
    }

    #[test]
    fn receiver_instrumentation_keeps_the_enclosing_debug_object_identity() -> anyhow::Result<()> {
        let _object = enter_debug_object_keyed(1_u64 << 63 | 7, "Worker", Some("worker-7".into()));
        let _receiver = enter_debug_object_with_id(42, &"behavior");
        let object = active_debug_object().ok_or_else(|| anyhow::anyhow!("Missing debug object scope"))?;
        assert_eq!(object.id, 1_u64 << 63 | 7);
        assert_eq!(object.name, "Worker");
        assert_eq!(object.key.as_deref(), Some("worker-7"));
        Ok(())
    }

    #[test]
    fn runtime_graph_breakpoints_match_exact_function_and_node() -> anyhow::Result<()> {
        let directory = tempfile::tempdir()?;
        let breakpoints = directory.path().join("graph-breakpoints");
        let resume = directory.path().join("graph-resume");
        fs::write(&breakpoints, "crate::demo::run\t7\ncrate::demo::other\t8\n")?;
        fs::write(&resume, "12")?;

        assert_eq!(
            runtime_graph_breakpoint(&breakpoints, &resume, "crate::demo::run", 7, 1, None, None),
            Some(resume.clone())
        );
        assert!(
            runtime_graph_breakpoint(&breakpoints, &resume, "crate::demo::run", 8, 1, None, None)
                .is_none()
        );
        assert!(
            runtime_graph_breakpoint(
                &breakpoints,
                &resume,
                "crate::demo::missing",
                7,
                1,
                None,
                None
            )
            .is_none()
        );
        Ok(())
    }

    #[test]
    fn runtime_graph_breakpoints_respect_selected_debug_object() -> anyhow::Result<()> {
        let directory = tempfile::tempdir()?;
        let breakpoints = directory.path().join("graph-breakpoints");
        let resume = directory.path().join("graph-resume");
        fs::write(&breakpoints, "crate::demo::run\t7\n")?;
        let object = DebugObjectInfo {
            id: 42,
            name: "Worker".into(),
            key: None,
        };

        assert_eq!(
            runtime_graph_breakpoint(
                &breakpoints,
                &resume,
                "crate::demo::run",
                7,
                1,
                Some(&object),
                Some(42),
            ),
            Some(resume.clone())
        );
        assert!(
            runtime_graph_breakpoint(
                &breakpoints,
                &resume,
                "crate::demo::run",
                7,
                1,
                Some(&object),
                Some(99),
            )
            .is_none()
        );
        assert!(
            runtime_graph_breakpoint(
                &breakpoints,
                &resume,
                "crate::demo::run",
                7,
                1,
                None,
                Some(42),
            )
            .is_none()
        );
        Ok(())
    }

    #[test]
    fn nested_node_timers_exclude_only_their_own_task_graph_waits() {
        let task = u64::MAX;
        let other = task - 1;
        let ms = Duration::from_millis;
        let outer = start_node_timer(task);
        let parallel = start_node_timer(other);
        record_graph_wait(task, ms(400));
        let inner = start_node_timer(task);
        std::thread::spawn(move || record_graph_wait(task, ms(300)))
            .join()
            .unwrap_or_else(|e| std::panic::resume_unwind(e));
        assert_eq!(finish_node_timer(task, inner, ms(325)), ms(25));
        assert_eq!(finish_node_timer(task, outer, ms(750)), ms(50));
        assert_eq!(finish_node_timer(other, parallel, ms(750)), ms(750));
        assert!(!NODE_TIMINGS.lock().unwrap_or_else(std::sync::PoisonError::into_inner).contains_key(&task));
    }

    #[test]
    fn runtime_graph_pause_waits_for_a_new_resume_sequence() -> anyhow::Result<()> {
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("graph-resume");
        fs::write(&path, "")?;
        let (released_sender, released_receiver) = std::sync::mpsc::channel();
        let first_path = path.clone();
        let first_sender = released_sender.clone();
        let first = std::thread::spawn(move || {
            wait_for_runtime_graph_resume(&first_path, 4);
            assert!(first_sender.send(4).is_ok());
        });
        let second_path = path.clone();
        let second = std::thread::spawn(move || {
            wait_for_runtime_graph_resume(&second_path, 5);
            assert!(released_sender.send(5).is_ok());
        });

        std::thread::sleep(Duration::from_millis(20));
        fs::write(&path, "4\n")?;
        assert_eq!(released_receiver.recv_timeout(Duration::from_secs(1))?, 4);
        assert!(
            released_receiver
                .recv_timeout(Duration::from_millis(25))
                .is_err()
        );
        fs::write(&path, "4\n5\n")?;
        assert_eq!(released_receiver.recv_timeout(Duration::from_secs(1))?, 5);
        first
            .join()
            .map_err(|_| anyhow::anyhow!("first runtime graph pause worker panicked"))?;
        second
            .join()
            .map_err(|_| anyhow::anyhow!("second runtime graph pause worker panicked"))?;
        Ok(())
    }

    #[test]
    fn watch_values_are_capped_by_unicode_character_count() {
        use std::fmt::Write as _;

        let mut output = WatchBuffer::default();
        assert!(output.write_str(&"я".repeat(400)).is_ok());
        let value = output.finish();
        assert_eq!(value.chars().count(), 160);
        assert!(value.ends_with('…'));
    }

    #[test]
    fn watch_names_are_capped_too() {
        let name = limit_watch_name(&"x".repeat(200));
        assert_eq!(name.chars().count(), 65);
        assert!(name.ends_with('…'));
    }
}
