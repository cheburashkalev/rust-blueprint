use eframe::egui;
use egui_dock::{DockState, NodeIndex};

use super::Pane;

pub(super) enum Edge {
    Left,
    Right,
    Top,
    Bottom,
}

pub(super) fn default_layout() -> DockState<Pane> {
    let mut state = DockState::new(vec![Pane::Graph]);
    let main = state.main_surface_mut();
    let [center, left] = main.split_left(
        NodeIndex::root(),
        0.23,
        vec![Pane::CargoProject, Pane::Palette],
    );
    main.split_below(left, 0.42, vec![Pane::MyBlueprint]);
    let [graph, _] = main.split_right(center, 0.74, vec![Pane::Inspector]);
    main.split_below(
        graph,
        0.83,
        vec![Pane::Console, Pane::Problems, Pane::Source],
    );
    state
}

pub(super) fn open_pane(state: &mut DockState<Pane>, pane: Pane) {
    if state.find_tab(&pane).is_none() {
        match pane {
            Pane::Libraries | Pane::Plugins | Pane::CargoProject => {
                let window = state.add_window(vec![pane]);
                if let Some(settings) = state.get_window_state_mut(window) {
                    let size = if matches!(pane, Pane::Libraries | Pane::CargoProject) {
                        egui::vec2(570.0, 590.0)
                    } else {
                        egui::vec2(320.0, 210.0)
                    };
                    settings.set_size(size);
                }
            }
            Pane::Inspector => {
                let main = state.main_surface_mut();
                if main.is_empty() {
                    main.push_to_first_leaf(pane);
                } else {
                    main.split_right(NodeIndex::root(), 0.76, vec![pane]);
                }
            }
            Pane::Graph
            | Pane::Palette
            | Pane::Console
            | Pane::Source
            | Pane::Problems
            | Pane::MyBlueprint => {
                let peers = match pane {
                    Pane::Console | Pane::Source | Pane::Problems => {
                        [Pane::Console, Pane::Source, Pane::Graph]
                    }
                    Pane::MyBlueprint => [Pane::Palette, Pane::Inspector, Pane::Graph],
                    _ => [Pane::Graph, Pane::Inspector, Pane::Palette],
                };
                if let Some((surface, node, _)) = peers.iter().find_map(|peer| state.find_tab(peer))
                {
                    state[surface][node].append_tab(pane);
                } else {
                    state.main_surface_mut().push_to_first_leaf(pane);
                }
            }
        }
    }
    if let Some(location @ (surface, node, _)) = state.find_tab(&pane) {
        state.set_active_tab(location);
        state.set_focused_node_and_surface((surface, node));
    }
}

pub(super) fn dock_pane(state: &mut DockState<Pane>, pane: Pane, edge: Edge) {
    let Some(location) = state.find_tab(&pane) else {
        return;
    };
    if state.remove_tab(location).is_none() {
        return;
    }
    let main = state.main_surface_mut();
    let root = NodeIndex::root();
    if main.is_empty() {
        main.push_to_first_leaf(pane);
    } else {
        match edge {
            Edge::Left => main.split_left(root, 0.22, vec![pane]),
            Edge::Right => main.split_right(root, 0.78, vec![pane]),
            Edge::Top => main.split_above(root, 0.22, vec![pane]),
            Edge::Bottom => main.split_below(root, 0.78, vec![pane]),
        };
    }
    open_pane(state, pane);
}
