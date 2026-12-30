//! The differences between two texts.

/// The number of comparisons that take a noticeable time. Larger changes appear as one
/// block.
const LIMIT: usize = 4_000_000;
/// The unchanged lines around a change.
const CONTEXT: usize = 3;

/// A text before and after a change. An empty text means that it does not exist.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Document {
    pub name: String,
    pub before: String,
    pub after: String,
}

/// The differences between two texts in the unified format.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Patch {
    pub text: String,
    /// The number of lines with the unchanged lines around them.
    pub height: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Step {
    Same,
    Removed,
    Added,
}

/// Compares two texts. Returns `None` if they are equal.
pub fn diff(name: &str, before: &str, after: &str) -> Option<Patch> {
    if before == after {
        return None;
    }
    let (before, after): (Vec<&str>, Vec<&str>) =
        (before.lines().collect(), after.lines().collect());
    let steps = steps(&before, &after);
    let mut text = format!("--- a/{name}\n+++ b/{name}\n");
    let mut height = 0;
    let (mut old, mut new) = (0, 0);
    let mut index = 0;
    while index < steps.len() {
        let Some(change) = steps[index..].iter().position(|step| *step != Step::Same) else {
            break;
        };
        let start = (index + change).saturating_sub(CONTEXT).max(index);
        // Two changes with few lines between them share a block.
        let mut end = index + change;
        let mut last = end;
        while end < steps.len() && end <= last + 2 * CONTEXT {
            if steps[end] != Step::Same {
                last = end;
            }
            end += 1;
        }
        let end = (last + 1 + CONTEXT).min(steps.len());
        old += start - index;
        new += start - index;
        let part = &steps[start..end];
        let old_count = part.iter().filter(|step| **step != Step::Added).count();
        let new_count = part.iter().filter(|step| **step != Step::Removed).count();
        // An empty side has the number of the line before it.
        let first = |line: usize, count: usize| line + usize::from(count > 0);
        text.push_str(&format!(
            "@@ -{},{old_count} +{},{new_count} @@\n",
            first(old, old_count),
            first(new, new_count)
        ));
        for step in part {
            let (sign, line) = match step {
                Step::Same => (' ', before[old]),
                Step::Removed => ('-', before[old]),
                Step::Added => ('+', after[new]),
            };
            old += usize::from(*step != Step::Added);
            new += usize::from(*step != Step::Removed);
            text.push(sign);
            text.push_str(line);
            text.push('\n');
        }
        height += part.len();
        index = end;
    }
    // Texts that differ only in the last line break have no visible difference.
    (height > 0).then_some(Patch { text, height })
}

/// Finds the longest common lines.
fn steps(before: &[&str], after: &[&str]) -> Vec<Step> {
    let start = before
        .iter()
        .zip(after)
        .take_while(|(before, after)| before == after)
        .count();
    let end = before[start..]
        .iter()
        .rev()
        .zip(after[start..].iter().rev())
        .take_while(|(before, after)| before == after)
        .count();
    let old = &before[start..before.len() - end];
    let new = &after[start..after.len() - end];
    let mut steps = vec![Step::Same; start];
    if old.len().saturating_mul(new.len()) > LIMIT {
        steps.extend(old.iter().map(|_| Step::Removed));
        steps.extend(new.iter().map(|_| Step::Added));
    } else {
        // Each cell contains the number of common lines from there to the end.
        let width = new.len() + 1;
        let mut common = vec![0_u32; (old.len() + 1) * width];
        for i in (0..old.len()).rev() {
            for j in (0..new.len()).rev() {
                common[i * width + j] = if old[i] == new[j] {
                    common[(i + 1) * width + j + 1] + 1
                } else {
                    common[(i + 1) * width + j].max(common[i * width + j + 1])
                };
            }
        }
        let (mut i, mut j) = (0, 0);
        while i < old.len() || j < new.len() {
            if i < old.len() && j < new.len() && old[i] == new[j] {
                steps.push(Step::Same);
                (i, j) = (i + 1, j + 1);
            } else if j == new.len()
                || (i < old.len() && common[(i + 1) * width + j] >= common[i * width + j + 1])
            {
                steps.push(Step::Removed);
                i += 1;
            } else {
                steps.push(Step::Added);
                j += 1;
            }
        }
    }
    steps.extend(std::iter::repeat_n(Step::Same, end));
    steps
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_changed_line_is_a_block() {
        let before = "a\nb\nc\nd\ne\nf\ng\nh\ni\n";
        let patch = diff("x.yaml", before, &before.replace('e', "E")).unwrap();
        assert_eq!(
            patch.text,
            "--- a/x.yaml\n+++ b/x.yaml\n@@ -2,7 +2,7 @@\n b\n c\n d\n-e\n+E\n f\n g\n h\n"
        );
        assert_eq!(patch.height, 8);
        assert_eq!(diff("x", "a\n", "a\n"), None);
        assert_eq!(diff("x", "a\n", "a"), None);
    }

    #[test]
    fn distant_changes_have_their_own_blocks() {
        let lines: Vec<String> = (0..30).map(|number| number.to_string()).collect();
        let before = lines.join("\n");
        let after = before.replace("\n4\n", "\nx\n").replace("\n25\n", "\n");
        let patch = diff("x", &before, &after).unwrap();
        assert_eq!(patch.text.matches("@@ -").count(), 2);
        assert!(patch.text.contains("@@ -23,7 +23,6 @@"));
    }

    #[test]
    fn a_new_text_has_only_added_lines() {
        let patch = diff("x", "", "a\nb\n").unwrap();
        assert!(patch.text.ends_with("@@ -0,0 +1,2 @@\n+a\n+b\n"));
    }

    #[test]
    fn the_component_reads_every_patch() {
        let texts = ["", "a\nb\nc", "a\nx\nc\nd", "b\n\n- y\n+ z"];
        for before in texts {
            for after in texts {
                if let Some(patch) = diff("a b.yaml", before, after) {
                    let files = gpui_kit::component::diff::DiffFile::parse(&patch.text);
                    assert_eq!(files.unwrap().len(), 1);
                }
            }
        }
    }
}
