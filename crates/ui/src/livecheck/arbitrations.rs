use super::Check;

pub(super) const CHECKS: [Check; 2] = [
    Check {
        id: "arbitrations_current",
        title: "Current rotation and countdown",
        hint: "Compare the current rotation with Orbiter Navigation and the countdown with the next UTC hour. Mark UNVERIFIED if Arbitrations are unavailable.",
    },
    Check {
        id: "arbitrations_schedule",
        title: "Scheduled rotations and tier filters",
        hint: "Check upcoming and past scheduled ordering, page controls and tier filters including Unrated. Leave notes blank.",
    },
];
