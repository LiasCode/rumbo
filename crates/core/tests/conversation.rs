use rumbo_core::{Block, Conversation, INTERRUPTED, Message, Role, Said, ToolCall, ToolResult};

fn call(id: &str) -> Block {
    Block::ToolCall(ToolCall {
        id: id.to_string(),
        name: "read".to_string(),
        args: "{}".to_string(),
    })
}

fn result(id: &str, text: &str, is_error: bool) -> ToolResult {
    ToolResult {
        id: id.to_string(),
        text: text.to_string(),
        is_error,
        ..ToolResult::default()
    }
}

fn text(text: &str) -> Block {
    Block::text(text)
}

#[test]
fn what_is_said_in_a_row_is_one_message_of_the_user() {
    let mut conversation = Conversation::new();

    assert!(!conversation.awaits_answer());

    conversation.say("one");
    conversation.say("two");

    assert!(conversation.awaits_answer());
    assert_eq!(
        conversation.messages(),
        [Message {
            role: Role::User,
            content: vec![text("one"), text("two")],
        }]
    );
}

#[test]
fn a_call_without_a_result_is_closed_before_anything_else_is_said() {
    let mut conversation = Conversation::new();

    conversation.say("go");
    conversation.answer(vec![call("a"), call("b"), call("c")]);
    conversation.result(result("b", "done", false));
    conversation.say("stop that");

    assert_eq!(
        conversation.messages()[2],
        Message {
            role: Role::User,
            content: vec![
                Block::ToolResult(result("b", "done", false)),
                Block::ToolResult(result("a", INTERRUPTED, true)),
                Block::ToolResult(result("c", INTERRUPTED, true)),
                text("stop that"),
            ],
        }
    );

    // Nothing is left open, so closing again adds nothing.
    let before = conversation.clone();

    conversation.interrupt();

    assert_eq!(conversation, before);
}

#[test]
fn messages_kept_elsewhere_make_the_same_conversation() {
    let mut conversation = Conversation::new();

    conversation.say("go");
    conversation.answer(vec![call("a")]);

    let stored = serde_json::to_string(conversation.messages()).unwrap();
    let messages: Vec<Message> = serde_json::from_str(&stored).unwrap();
    let mut restored = Conversation::from(messages);

    assert_eq!(restored, conversation);

    restored.interrupt();

    assert_eq!(
        restored.into_messages()[2].content,
        [Block::ToolResult(result("a", INTERRUPTED, true))]
    );
}

#[test]
fn the_files_a_person_gives_are_named_after_what_they_said() {
    let said = |text: &str, files: &[&str]| {
        Said {
            text: text.to_string(),
            files: files.iter().map(ToString::to_string).collect(),
            ..Said::default()
        }
        .words()
    };

    let files = ["a.png", "/tmp/b.pdf"];

    assert_eq!(said("look", &[]), "look");

    assert_eq!(
        said("look", &files),
        "look\n\n[file given: a.png]\n[file given: /tmp/b.pdf]"
    );

    assert_eq!(
        said("", &files),
        "[file given: a.png]\n[file given: /tmp/b.pdf]"
    );
}
