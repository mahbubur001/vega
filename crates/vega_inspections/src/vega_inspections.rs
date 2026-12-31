//! PhpStorm's inspections: VEGA's own PHP checks while typing, and Inspect
//! Project, one list of what every check finds in the whole project.

mod inspect;
mod linters;
mod live;
mod view;

use gpui::{App, actions};

actions!(
    inspections,
    [
        /// Checks all PHP files of the project and lists the problems.
        InspectProject,
        /// Opens the chosen problem of Inspect Project with its fixes.
        FixProblem
    ]
);

pub fn init(cx: &mut App) {
    live::init(cx);
    view::init(cx);
}

#[cfg(test)]
mod tests;
