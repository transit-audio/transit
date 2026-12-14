//! The CSV text of a recorded trace reads back through the reader of the saved Focusrite trace.
use super::*;
use crate::device_clock::stamp_trace::{COLUMNS, Row, SAVED_COLUMNS, column_header, comment};

fn sequence() -> Vec<Row> {
    let qualities = [Quality::Arrival, Quality::BackendEstimate, Quality::Measured, Quality::Invalid];
    let mut rows = Vec::new();
    for i in 0..12u64 {
        for (n, direction) in [Direction::Input, Direction::Output].into_iter().enumerate() {
            rows.push(Row {
                open: 0,
                direction,
                index: i,
                first_frame: i * 128 + n as u64,
                frames: 128,
                nominal_rate: 48_000,
                stamp: Stamp {
                    host_callback_ns: 1_000_000_000 + i * 2_666_666 + n as u64 * 7,
                    // Signed offsets from the first callback: negative values are legal.
                    backend_callback_ns: i as i64 * 2_666_000 - 3_000_000 * n as i64,
                    backend_frame_ns: i as i64 * 2_666_000 - 2_666_666,
                    quality: qualities[(i as usize + n) % qualities.len()],
                    offset_uncertainty_ns: (i % 3 == 0).then_some(1_234 + i),
                },
            });
        }
    }
    rows
}

fn document(rows: &[Row]) -> String {
    let mut text = comment("a header line of a capture") + "\n" + &column_header() + "\n";
    for row in rows {
        text.push_str(&row.line());
        text.push('\n');
    }
    text + &comment("trailer: rows=24") + "\n"
}

#[test]
fn a_written_trace_reads_back_through_the_saved_traces_reader() {
    let rows = sequence();
    let text = document(&rows);
    for direction in [Direction::Input, Direction::Output] {
        let read = trace_callbacks(&text, 0, direction);
        let wanted: Vec<&Row> = rows.iter().filter(|r| r.direction == direction).collect();
        assert_eq!(read.len(), wanted.len());
        for (callback, row) in read.iter().zip(wanted) {
            assert_eq!(callback.frames, row.frames as usize);
            assert_eq!(callback.callback_ns, row.stamp.backend_callback_ns);
            assert_eq!(callback.frame_ns, row.stamp.backend_frame_ns);
            assert_eq!(callback.host_ns, Some(row.stamp.host_callback_ns));
        }
    }
    assert!(trace_callbacks(&text, 1, Direction::Input).is_empty(), "another open has no rows");
}

#[test]
fn every_appended_column_reads_back_exactly() {
    for row in sequence() {
        assert_eq!(Row::parse(&row.line()), Ok(row));
    }
    assert!(Row::parse("0,input,128,1,2,3").is_err(), "a saved-trace line lacks the appended columns");
    assert!(Row::parse(&sequence()[0].line().replace("input", "sideways")).is_err());
}

/// The saved trace's six columns lead the new format in the same order, and its own file still
/// carries that header, so one reader serves both.
#[test]
fn the_new_columns_extend_the_saved_trace_without_changing_it() {
    assert!(COLUMNS.starts_with(SAVED_COLUMNS));
    assert_eq!(&COLUMNS[SAVED_COLUMNS.len()..SAVED_COLUMNS.len() + 1], ",");
    let saved = include_str!("focusrite_asio_trace.csv");
    assert!(saved.lines().any(|line| line == comment(SAVED_COLUMNS)));
    let line = sequence()[0].line();
    assert!(line.starts_with("0,input,128,"), "{line}");
    assert_eq!(line.split(',').count(), COLUMNS.split(',').count());
}
