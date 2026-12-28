use super::{PolicyGroup, PolicyPosition};
use slint::{Model, ModelRc, SharedString};

// Walk the published order on key press. A collapsed group is still reachable;
// unavailable choices remain visible but never receive keyboard selection.
pub fn step(groups: ModelRc<PolicyGroup>, current: SharedString, down: bool) -> PolicyPosition {
    let mut first = None;
    let mut previous = None;
    let mut advance = current.is_empty();
    for group in groups.iter() {
        for item in group.choices.iter() {
            if item.id == current {
                if !down {
                    if let Some(prior) = previous {
                        return prior;
                    }
                }
                advance = true;
            }
            if item.disabled {
                continue;
            }
            let position = PolicyPosition {
                group: group.id.clone(),
                id: item.id.clone(),
            };
            if down && advance && position.id != current {
                return position;
            }
            first.get_or_insert_with(|| position.clone());
            previous = Some(position);
        }
    }
    if down { first } else { previous }.unwrap_or_default()
}
