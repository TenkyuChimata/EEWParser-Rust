//! Keep measurements in a single test so concurrent tests don't affect the allocator.
use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicUsize, Ordering};

struct CountingAllocator;
static TOTAL_REQUESTED: AtomicUsize = AtomicUsize::new(0);

// SAFETY: all allocations and deallocations are forwarded unchanged to System.
// Updating the counter does not inspect pointers or allocate.
unsafe impl GlobalAlloc for CountingAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        TOTAL_REQUESTED.fetch_add(layout.size(), Ordering::Relaxed);
        unsafe { System.alloc(layout) }
    }
    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        TOTAL_REQUESTED.fetch_add(layout.size(), Ordering::Relaxed);
        unsafe { System.alloc_zeroed(layout) }
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { System.dealloc(ptr, layout) }
    }
    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        TOTAL_REQUESTED.fetch_add(size, Ordering::Relaxed);
        unsafe { System.realloc(ptr, layout, size) }
    }
}

#[global_allocator]
static ALLOCATOR: CountingAllocator = CountingAllocator;

fn measure<T>(operation: impl FnOnce() -> T) -> (T, usize) {
    TOTAL_REQUESTED.store(0, Ordering::Relaxed);
    let result = operation();
    (result, TOTAL_REQUESTED.load(Ordering::Relaxed))
}

#[test]
fn xml_memory_budget_and_adjacent_text_growth_are_bounded() {
    let base = include_str!("fixtures/official/noto-first.xml");
    let fragmented = |count| {
        base.replace(
            "</Body>",
            &format!("<Text>{}</Text></Body>", "<![CDATA[x]]>".repeat(count)),
        )
    };
    let small = fragmented(5_000);
    let large = fragmented(10_000);
    let (small_result, small_total) = measure(|| eew_parser::parse_xml(small.as_bytes()));
    let (large_result, large_total) = measure(|| eew_parser::parse_xml(large.as_bytes()));
    assert_eq!(small_result.unwrap().body.text, Some("x".repeat(5_000)));
    assert_eq!(large_result.unwrap().body.text, Some("x".repeat(10_000)));
    // Doubling the number of CDATA fragments should keep allocation growth linear.
    assert!(
        large_total < small_total * 3,
        "allocation growth: {small_total} -> {large_total}"
    );

    let oversized_estimate = base.replace(
        "</Body>",
        &format!("<Text>{}</Text></Body>", "=".repeat(250_001)),
    );
    let (result, total) = measure(|| eew_parser::parse_xml(oversized_estimate.as_bytes()));
    assert!(matches!(result, Err(eew_parser::EewError::InvalidXml(_))));
    // Reject marker-heavy text before reserving storage for nonexistent attributes.
    assert!(
        total < 1_000_000,
        "unexpected allocations before rejection: {total}"
    );
}
