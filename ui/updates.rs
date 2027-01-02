//! What Update in the Dock menu does. The bundle tool (tools/app) includes this file too.
use dock_update::{App, Stage};

pub const UPDATES: App = App {
    name: "yt-download",
    source: "~/src/yt-download",
    installed: "/Applications/yt-download.app",
    stages: &[
        Stage {
            prefix: "Compiling yt-download ",
            percent: 45,
            message: "Building yt-download…",
        },
        // tools/app/package.zsh prints this once the build is ready to install.
        Stage {
            prefix: "Ready: ",
            percent: 95,
            message: "Installing yt-download…",
        },
    ],
    errors: &[],
    extra: &[],
};
