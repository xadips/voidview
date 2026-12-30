//! Allow only known, content-free messages into Windows notifications.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Payload {
    Whisper,
    Test,
    Other,
}

impl Payload {
    pub(crate) fn from_message(message: &str) -> Self {
        match message {
            "Warframe opened a private chat" => Self::Whisper,
            "Test notification from Voidview" => Self::Test,
            _ => Self::Other,
        }
    }

    pub(crate) fn text(self) -> &'static str {
        match self {
            Self::Whisper => "Warframe opened a private chat",
            Self::Test => "Test notification from Voidview",
            Self::Other => "Voidview has an alert. Open the app for details.",
        }
    }
}

pub(crate) fn dispatch(
    sender: &std::sync::mpsc::SyncSender<Payload>,
    message: &str,
) -> Result<(), std::sync::mpsc::TrySendError<Payload>> {
    sender.try_send(Payload::from_message(message))
}

#[cfg(test)]
mod tests {
    use super::Payload;

    #[test]
    fn known_messages_are_distinct_and_unknown_text_is_not_exposed() {
        let whisper = Payload::from_message("Warframe opened a private chat");
        let test = Payload::from_message("Test notification from Voidview");
        assert_eq!(whisper.text(), "Warframe opened a private chat");
        assert_eq!(test.text(), "Test notification from Voidview");
        assert_eq!(Payload::from_message("private player text"), Payload::Other);
        assert!(!Payload::Other.text().contains("private player text"));
        let (sender, receiver) = std::sync::mpsc::sync_channel(2);
        super::dispatch(&sender, "Warframe opened a private chat").unwrap();
        super::dispatch(&sender, "Test notification from Voidview").unwrap();
        assert_eq!(receiver.try_recv().unwrap(), whisper);
        assert_eq!(receiver.try_recv().unwrap(), test);
    }
}
