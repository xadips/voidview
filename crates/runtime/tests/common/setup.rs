pub fn setup(mode: runtime::access::AccessMode) -> runtime::access::PersistedSetup {
    runtime::access::PersistedSetup {
        mode,
        preferences: runtime::access::Preferences::default(),
    }
}
