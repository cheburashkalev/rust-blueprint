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
