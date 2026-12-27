use anyhow::{Context as _, Result};

use super::{
    ProjectKind,
    channels::{
        ChannelCreateError, ChannelReceiveError, ChannelSendError, bounded_channel, capacity,
        close_channel, disconnect_receiver, try_receive, try_send,
    },
    create_cargo_project,
    rust_modules::ModuleTree,
    write_project,
};
use crate::{
    graph::{EntryInput, Graph, Kind, Link, MatchArm, Node, NodeId, Pin},
    rust_nodes::RustFunction,
};

#[test]
fn capacity_full_and_payload_recovery_are_explicit() -> Result<()> {
    let (sender, receiver) = bounded_channel(2)?;
    assert_eq!(capacity(&sender), 2);
    assert_eq!(try_receive(&receiver), Err(ChannelReceiveError::Empty));
    assert_eq!(try_send(&sender, 10), Ok(()));
    assert_eq!(try_send(&sender, 20), Ok(()));
    assert_eq!(try_send(&sender, 30), Err(ChannelSendError::Full(30)));
    assert_eq!(try_receive(&receiver), Ok(10));
    assert_eq!(try_send(&sender, 30), Ok(()));
    assert_eq!(try_receive(&receiver), Ok(20));
    assert_eq!(try_receive(&receiver), Ok(30));

    let borrowed = String::from("scoped message");
    let (sender, receiver) = bounded_channel::<&str>(1)?;
    assert!(try_send(&sender, borrowed.as_str()).is_ok());
    assert_eq!(try_receive(&receiver), Ok("scoped message"));
    Ok(())
}

#[test]
fn closing_drains_queued_messages_before_reporting_closed() -> Result<()> {
    let (sender, receiver) = bounded_channel(1)?;
    assert!(try_send(&sender, "queued").is_ok());
    assert!(close_channel(&sender));
    assert!(!close_channel(&sender));
    assert_eq!(
        try_send(&sender, "rejected"),
        Err(ChannelSendError::Closed("rejected"))
    );
    assert_eq!(try_receive(&receiver), Ok("queued"));
    assert_eq!(try_receive(&receiver), Err(ChannelReceiveError::Closed));
    Ok(())
}

#[test]
fn dropped_senders_and_disconnected_receivers_have_distinct_results() -> Result<()> {
    let (sender, receiver) = bounded_channel(1)?;
    let clone = sender.clone();
    drop(sender);
    assert_eq!(try_send(&clone, 1), Ok(()));
    drop(clone);
    assert_eq!(try_receive(&receiver), Ok(1));
    assert_eq!(
        try_receive(&receiver),
        Err(ChannelReceiveError::Disconnected)
    );

    let (sender, receiver) = bounded_channel(1)?;
    assert!(try_send(&sender, 2).is_ok());
    assert!(disconnect_receiver(&receiver));
    assert!(!disconnect_receiver(&receiver));
    assert_eq!(try_send(&sender, 3), Err(ChannelSendError::Disconnected(3)));
    assert_eq!(
        try_receive(&receiver),
        Err(ChannelReceiveError::Disconnected)
    );
    Ok(())
}

#[test]
fn zero_capacity_is_rejected_and_payload_drop_runs_outside_the_lock() -> Result<()> {
    assert_eq!(
        bounded_channel::<i32>(0).err(),
        Some(ChannelCreateError::ZeroCapacity)
    );

    struct Reenter(Option<Box<dyn FnOnce() + Send>>);
    impl Drop for Reenter {
        fn drop(&mut self) {
            if let Some(callback) = self.0.take() {
                callback();
            }
        }
    }

    let (sender, receiver) = bounded_channel::<Reenter>(1)?;
    let reentrant_sender = sender.clone();
    assert!(
        try_send(
            &sender,
            Reenter(Some(Box::new(move || {
                assert_eq!(capacity(&reentrant_sender), 1);
            }))),
        )
        .is_ok()
    );
    assert!(disconnect_receiver(&receiver));
    Ok(())
}

#[test]
fn indexed_channel_calls_generate_a_graph_that_handles_send_failures() -> Result<()> {
    let project = tempfile::tempdir()?;
    let manifest =
        create_cargo_project(project.path(), "channel-node-fixture", ProjectKind::Binary)?;
    let root = manifest.parent().context("project root")?;
    let main = root.join("src/main.rs");
    std::fs::write(&main, "pub mod channels;\nfn main() {}\n")?;
    let main = main.canonicalize()?;
    let tree = ModuleTree::read(&main, root);
    let calls = tree.calls_from(&main, &[]).context("channel call nodes")?;
    let operation = |name: &str| -> Result<RustFunction> {
        calls
            .iter()
            .find(|function| function.path.ends_with(&format!("::{name}")))
            .cloned()
            .with_context(|| format!("Missing channel function `{name}`"))
    };
    let create = operation("bounded_channel")?;
    let send = operation("try_send")?;
    let receive = operation("try_receive")?;
    let close = operation("close_channel")?;
    let disconnect = operation("disconnect_receiver")?;
    let capacity_node = operation("capacity")?;
    for function in [
        &create,
        &send,
        &receive,
        &close,
        &disconnect,
        &capacity_node,
    ] {
        assert!(
            function.docs.signature.contains("Channel")
                || function.path.ends_with("bounded_channel"),
            "{}: {}",
            function.path,
            function.docs.signature
        );
    }
    assert!(send.returns.contains("ChannelSendError"));
    assert!(receive.returns.contains("ChannelReceiveError"));

    let mut graph = Graph::empty();
    graph.set_entry_inputs(vec![
        EntryInput {
            name: "sender".into(),
            rust_type: "&ChannelSender<i32>".into(),
        },
        EntryInput {
            name: "message".into(),
            rust_type: "i32".into(),
        },
    ]);
    let send_node = graph.place(Node::call(send), [200., 100.])?;
    let mut match_node = Node::palette(Kind::RustMatch(false));
    match_node.match_arms = [
        "Ok(())",
        "Err(crate::channels::ChannelSendError::Full(message))",
        "Err(crate::channels::ChannelSendError::Closed(message))",
        "Err(crate::channels::ChannelSendError::Disconnected(message))",
    ]
    .map(|pattern| MatchArm {
        pattern: pattern.into(),
        block: true,
    })
    .into();
    let match_node_id = graph.place(match_node, [440., 100.])?;
    let mut arms = Vec::new();
    for (index, text) in ["ok", "full", "closed", "disconnected"]
        .into_iter()
        .enumerate()
    {
        let mut statement = Node::new(Kind::RustStatement);
        statement.value = format!("println!(\"{text}\");");
        arms.push(graph.place(statement, [690., 100. + index as f32 * 100.])?);
    }

    let link = |from_node, from_slot, to_node, to_slot| Link {
        from: Pin {
            node: from_node,
            slot: from_slot,
        },
        to: Pin {
            node: to_node,
            slot: to_slot,
        },
    };
    graph.connect(link(NodeId(0), 0, send_node, 0))?;
    graph.connect(link(NodeId(0), 1, send_node, 1))?;
    graph.connect(link(NodeId(0), 2, send_node, 2))?;
    graph.connect(link(send_node, 0, match_node_id, 0))?;
    graph.connect(link(send_node, 1, match_node_id, 1))?;
    for (index, arm) in arms.into_iter().enumerate() {
        graph.connect(link(match_node_id, index + 1, arm, 0))?;
    }

    let body = crate::compiler::generate_body(&graph)?;

    let mut receive_graph = Graph::empty();
    receive_graph.set_entry_inputs(vec![EntryInput {
        name: "receiver".into(),
        rust_type: "&ChannelReceiver<i32>".into(),
    }]);
    let receive_node = receive_graph.place(Node::call(receive), [200., 100.])?;
    let mut receive_match = Node::palette(Kind::RustMatch(false));
    receive_match.match_arms = [
        "Ok(message)",
        "Err(crate::channels::ChannelReceiveError::Empty)",
        "Err(crate::channels::ChannelReceiveError::Closed)",
        "Err(crate::channels::ChannelReceiveError::Disconnected)",
    ]
    .map(|pattern| MatchArm {
        pattern: pattern.into(),
        block: true,
    })
    .into();
    let receive_match_id = receive_graph.place(receive_match, [440., 100.])?;
    let mut receive_arms = Vec::new();
    for (index, text) in ["received", "empty", "closed", "disconnected"]
        .into_iter()
        .enumerate()
    {
        let mut statement = Node::new(Kind::RustStatement);
        statement.value = format!("println!(\"{text}\");");
        receive_arms.push(receive_graph.place(statement, [690., 100. + index as f32 * 100.])?);
    }
    receive_graph.connect(link(NodeId(0), 0, receive_node, 0))?;
    receive_graph.connect(link(NodeId(0), 1, receive_node, 1))?;
    receive_graph.connect(link(receive_node, 0, receive_match_id, 0))?;
    receive_graph.connect(link(receive_node, 1, receive_match_id, 1))?;
    for (index, arm) in receive_arms.into_iter().enumerate() {
        receive_graph.connect(link(receive_match_id, index + 1, arm, 0))?;
    }
    let receive_body = crate::compiler::generate_body(&receive_graph)?;

    let program = format!(
        r#"
use crate::channels::{{bounded_channel, close_channel, disconnect_receiver, try_send, ChannelReceiver, ChannelSender}};
pub mod channels;
fn send_entry(sender: &ChannelSender<i32>, message: i32) {{
{body}
}}
fn receive_entry(receiver: &ChannelReceiver<i32>) {{
{receive_body}
}}
fn main() {{
    let (success_sender, _success_receiver) = bounded_channel::<i32>(1).unwrap();
    send_entry(&success_sender, 1);
    let (full_sender, _full_receiver) = bounded_channel::<i32>(1).unwrap();
    try_send(&full_sender, 1).unwrap();
    send_entry(&full_sender, 2);
    let (closed_sender, _closed_receiver) = bounded_channel::<i32>(1).unwrap();
    close_channel(&closed_sender);
    send_entry(&closed_sender, 3);
    let (disconnected_sender, disconnected_receiver) = bounded_channel::<i32>(1).unwrap();
    disconnect_receiver(&disconnected_receiver);
    send_entry(&disconnected_sender, 4);
    let (received_sender, received_receiver) = bounded_channel::<i32>(1).unwrap();
    try_send(&received_sender, 5).unwrap();
    receive_entry(&received_receiver);
    let (_empty_sender, empty_receiver) = bounded_channel::<i32>(1).unwrap();
    receive_entry(&empty_receiver);
    let (closed_sender, closed_receiver) = bounded_channel::<i32>(1).unwrap();
    close_channel(&closed_sender);
    receive_entry(&closed_receiver);
    let (disconnected_sender, disconnected_receiver) = bounded_channel::<i32>(1).unwrap();
    drop(disconnected_sender);
    receive_entry(&disconnected_receiver);
}}
"#
    );
    let generated = tempfile::tempdir()?;
    write_project(&program, generated.path(), &Default::default())?;
    let main = generated.path().join("src/main.rs");
    let executable = generated
        .path()
        .join(format!("channel-nodes{}", std::env::consts::EXE_SUFFIX));
    let compilation = std::process::Command::new("rustc")
        .args(["--edition=2024", "-Awarnings"])
        .arg(&main)
        .arg("-o")
        .arg(&executable)
        .output()?;
    assert!(
        compilation.status.success(),
        "Generated channel graph did not compile:\n{}\n{body}",
        String::from_utf8_lossy(&compilation.stderr)
    );
    let execution = std::process::Command::new(executable).output()?;
    assert!(execution.status.success());
    assert_eq!(
        String::from_utf8_lossy(&execution.stdout)
            .lines()
            .collect::<Vec<_>>(),
        [
            "ok",
            "full",
            "closed",
            "disconnected",
            "received",
            "empty",
            "closed",
            "disconnected"
        ]
    );
    Ok(())
}

#[test]
fn new_rust_projects_install_all_typed_runtime_modules() -> Result<()> {
    let directory = tempfile::tempdir()?;
    for (name, kind, root_file) in [
        ("channels-bin", ProjectKind::Binary, "main.rs"),
        ("channels-lib", ProjectKind::Library, "lib.rs"),
        ("channels-http", ProjectKind::HttpApi, "main.rs"),
    ] {
        let manifest = create_cargo_project(directory.path(), name, kind)?;
        let root = manifest.parent().context("project root")?;
        let source = std::fs::read_to_string(root.join("src").join(root_file))?;
        assert!(source.contains("pub mod event_dispatcher;"));
        assert!(source.contains("pub mod channels;"));
        assert!(source.contains("pub mod timers;"));
        assert!(source.contains("pub mod tasks;"));
        assert!(source.contains("pub use channels::{"));
        assert!(source.contains("pub use timers::{"));
        assert!(source.contains("pub use tasks::{"));
        assert!(root.join("src/event_dispatcher.rs").is_file());
        assert!(root.join("src/channels.rs").is_file());
        assert!(root.join("src/timers.rs").is_file());
        assert!(root.join("src/tasks.rs").is_file());
    }
    Ok(())
}
