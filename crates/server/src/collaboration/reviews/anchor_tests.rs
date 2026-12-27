use super::{Lost::*, Position::*, State::*, *};
use rand::{Rng, SeedableRng, rngs::StdRng, seq::SliceRandom};

fn place(old: &str, new: &str, from: Position) -> Position {
    let (old, new) = (normalize(old), normalize(new));
    Comparison::new(&Text::markdown(&old), &Text::markdown(&new), false).place(from)
}

/// Places a comment on one line that was `exact` in the old version.
fn line(old: &str, new: &str, at: u32) -> Position {
    place(old, new, At(Exact, at, at))
}

fn line_of(text: &str, wanted: &str) -> u32 {
    1 + text.split('\n').position(|l| l == wanted).unwrap() as u32
}

/// A section with a subheading and six fields: three equal lines on each side of the value.
fn section(title: &str, owner: &str) -> String {
    let fields = [
        "环境：待定",
        "平台：待定",
        owner,
        "备注：待定",
        "风险：待定",
        "截止：待定",
    ];
    format!("{title}\n\n### 状态\n\n{}", fields.join("\n\n"))
}

#[test]
fn result_review_repeated_templates_are_lost() {
    let a = [
        "# 计划\n\n## 甲\n\n负责人：待定",
        "# 计划\n\n## 甲\n\n负责人：张三\n\n## 乙\n\n负责人：待定",
    ];
    assert_eq!(line(a[0], a[1], 5), Lost(Neighbors), "H1-A");
    let b = a.map(|text| format!("{text}\n\n## 附录\n\n说明"));
    assert_eq!(line(&b[0], &b[1], 5), Lost(Neighbors), "H1-B");
    assert_eq!(
        line(
            "# 列表\n\n- 任务一\n- 结论：未完成",
            "# 列表\n\n- 任务一\n- 结论：已完成\n- 任务二\n- 结论：未完成",
            4
        ),
        Lost(Neighbors),
        "H1-C"
    );

    let (open, done) = ("负责人：待定", "负责人：张三");
    let doc = |sections: &[String]| format!("# 方案\n\n{}", sections.join("\n\n"));
    let old = doc(&[section("## 甲", open)]);
    let added = doc(&[section("## 甲", done), section("## 乙", open)]);
    let both = doc(&[section("## 甲", open), section("## 乙", done)]);
    let at = line_of(&old, open);
    assert_eq!(line(&old, &added, at), Lost(Headings), "N1 new section");
    let appendix = "\n\n## 附录\n\n说明";
    assert_eq!(
        line(
            &format!("{old}{appendix}"),
            &format!("{added}{appendix}"),
            at
        ),
        Lost(Headings),
        "N1 with appendix"
    );
    assert_eq!(line(&both, &added, at), Lost(Headings), "N1 swapped");
    let replaced = doc(&[section("## 乙", open)]);
    assert_eq!(line(&both, &replaced, at), Lost(Headings), "N1 replaced");

    // Known limit: bold titles are not headings, so the copy cannot be told apart.
    let bold = [
        doc(&[section("**甲**", open).replace("### 状态", "**状态**")]),
        doc(&[section("**甲**", done), section("**乙**", open)]).replace("### 状态", "**状态**"),
    ];
    let moved = 1 + bold[1]
        .split('\n')
        .collect::<Vec<_>>()
        .iter()
        .rposition(|l| *l == open)
        .unwrap() as u32;
    assert_eq!(
        line(&bold[0], &bold[1], at),
        At(Moved, moved, moved),
        "N1 limit"
    );
}

#[test]
fn result_review_repeated_headings_are_lost() {
    let (open, done) = ("负责人：待定", "负责人：张三");
    let once = format!("# 方案\n\n{}", section("## 甲", open));
    let twice = format!(
        "# 方案\n\n{}\n\n{}",
        section("## 甲", done),
        section("## 甲", open)
    );
    let at = line_of(&once, open);
    assert_eq!(
        line(&once, &twice, at),
        Lost(Headings),
        "repeated in the new version"
    );
    let second = line_of(&twice, open);
    assert_eq!(
        line(&twice, &once, second),
        Lost(Headings),
        "repeated in the old version"
    );
    assert_eq!(
        line(&twice, &twice, second),
        Lost(Headings),
        "repeated in both"
    );
    // The quote changed, so only its neighbours identify the place.
    assert_eq!(line("# a\nX\nend", "# a\nY\nend\n# a", 2), Lost(Neighbors));
    assert_eq!(
        line("# a\nX\n\nend\n1\n2", "# a\nY\n\nend\n1\n2\n# a", 2),
        Lost(Headings)
    );

    // A repeated parent is as ambiguous as a repeated heading.
    let parents = "# a\n## x\nX\n# a\n## y\nY";
    assert_eq!(line(parents, parents, 3), Lost(Headings));
    // The same name under different parents, or at another level, is another section.
    let distinct = "# a\n## x\nX\n### x\nY\n# b\n## x\nZ";
    for at in [3, 5, 8] {
        assert_eq!(line(distinct, distinct, at), At(Exact, at, at));
    }
    // Above the first heading there is nothing to confuse.
    assert_eq!(line("X\n# a\n# a", "X\n# a\n# a", 1), At(Exact, 1, 1));
    // Level counts, and so does a renamed heading.
    assert_eq!(
        line("# a\n1\n2\n3\nX", "## a\n1\n2\n3\nX", 5),
        Lost(Headings)
    );
    assert_eq!(
        line("# a\n1\n2\n3\nX", "# b\n1\n2\n3\nX", 5),
        Lost(Headings)
    );
}

#[test]
fn result_review_headings_inside_fences_do_not_count() {
    let body = format!("# 方案\n\n{}", section("## 甲", "负责人：待定"));
    for (open, close) in [("```", "```"), ("~~~~ text", "~~~~~"), ("  ```sh", "```")] {
        let old = format!("{open}\n# x\n{close}\n\n{body}");
        let new = format!("{open}\n# y\n# y\n{close}\n\n{body}");
        let at = line_of(&old, "负责人：待定");
        assert_eq!(line(&old, &new, at), At(Moved, at + 1, at + 1), "{open}");
    }
    // Neither a shorter nor a different marker ends a fence; inline code does not start one.
    let headings = |text: &str| {
        Text::markdown(text)
            .cut(
                "",
                text.split('\n').count() as u32,
                text.split('\n').count() as u32,
            )
            .unwrap()
            .headings
    };
    assert_eq!(
        headings("# a\n````\n```\n~~~~\n# b\n```` x\n# c\nX"),
        ["# a"]
    );
    assert_eq!(headings("```a`b\n# a\nX"), ["# a"]);
    assert_eq!(
        headings("# a\n## b\n### c\n## d\n#e\n    # f\n####### g\n##\th\t\nX"),
        ["# a", "## h"]
    );
}

#[test]
fn result_review_changed_text() {
    let old = "a\n\nX\n\nb";
    assert_eq!(line(old, "a\n\nb", 3), Lost(Removed), "M1");
    let changed = At(Changed, 3, 3);
    assert_eq!(line(old, "a\n\nY\n\nb", 3), changed, "M2 v1 to v2");
    assert_eq!(
        place("a\n\nY\n\nb", "a\n\nY\n\nb", changed),
        changed,
        "M2 v2 to v3"
    );
    assert_eq!(
        place("a\n\nY\n\nb", "a\n\n\nY\n\nb", changed),
        At(Changed, 4, 4)
    );
    assert_eq!(line(old, "a\n\nb\n\nY", 3), Lost(Neighbors));
    assert_eq!(line("X", "Y", 1), Lost(Removed), "whole document replaced");
    assert_eq!(
        line("X\n\nb", "\n\nY\n\nb", 1),
        At(Changed, 3, 3),
        "start of the file"
    );
    assert_eq!(
        line("a\n\nX", "a\n\nY\nZ\n\n", 3),
        At(Changed, 3, 4),
        "end of the file"
    );
    // The neighbours were already repeated, so what is between them now may be the other text.
    let blocks = "1\n2\n3\nX\n4\n5\n6\n1\n2\n3\nZ\n4\n5\n6";
    assert_eq!(line(blocks, "1\n2\n3\nZ\n4\n5\n6", 4), Lost(Repeated));

    let lines = |n: usize| format!("a\n{}\nb", vec!["y"; n].join("\n\n"));
    assert_eq!(line("a\nX\nb", &lines(20), 2), At(Changed, 2, 40));
    assert_eq!(line("a\nX\nb", &lines(21), 2), Lost(Size));
    let long = |n: usize| format!("a\n{}\nb", vec!["y"; n].join("\n"));
    let old = format!("a\n{}\nb", vec!["X"; 100].join("\n"));
    assert_eq!(
        place(&old, &long(200), At(Exact, 2, 101)),
        At(Changed, 2, 201)
    );
    assert_eq!(place(&old, &long(201), At(Exact, 2, 101)), Lost(Size));
    assert_eq!(
        place(&old, &lines(101), At(Exact, 2, 101)),
        Lost(Size),
        "201 lines with blanks"
    );
    for (bytes, wanted) in [
        (8192, At(Changed, 3, 3)),
        (8193, Lost(Size)),
        (9216, Lost(Size)),
    ] {
        assert_eq!(
            line(
                "a\n\nX\n\nb",
                &format!("a\n\n{}\n\nb", "x".repeat(bytes)),
                3
            ),
            wanted,
            "N7"
        );
    }
}

#[test]
fn result_review_unchanged_and_shifted_text() {
    let text = "p\nq\nr\nX\ns\nt\nu";
    assert_eq!(line("a\n\nX\n\nb", "a\n\nX\n\nb", 3), At(Exact, 3, 3));
    assert_eq!(
        line("a\n\nX\n\nb", "a\r\n\r\nX \t\r\n\r\nb", 3),
        At(Exact, 3, 3),
        "CRLF"
    );
    assert_eq!(line(text, &format!("z\n{text}"), 4), At(Moved, 5, 5));
    assert_eq!(place(text, text, At(Manual, 4, 4)), At(Exact, 4, 4));
    assert_eq!(place(text, text, Lost(Size)), Lost(Size), "lost stays lost");
    assert_eq!(
        line(text, "p\nq\nr\nX\ns2\nt\nu", 4),
        Lost(Neighbors),
        "one side edited"
    );
    assert_eq!(line(&format!("{text}\n{text}"), text, 4), Lost(Repeated));
    assert_eq!(line(text, &format!("{text}\n{text}"), 4), Lost(Repeated));
    assert_eq!(line(text, text, 0), Lost(Outside));
    assert_eq!(line(text, text, 8), Lost(Outside));
    assert_eq!(place(text, text, At(Exact, 5, 4)), Lost(Outside));

    // First and last lines are held by the edges of the file.
    assert_eq!(line(text, &format!("{text}\nv"), 1), At(Exact, 1, 1));
    assert_eq!(line(text, &format!("o\n{text}"), 7), At(Moved, 8, 8));
    assert_eq!(line(text, &format!("o\n{text}"), 1), Lost(Neighbors));
    assert_eq!(line(text, &format!("{text}\nv"), 7), Lost(Neighbors));

    // Repeats count even when they overlap.
    let found = |lines: &[u32], quote: &[u32]| matches(lines, quote).collect::<Vec<_>>();
    assert_eq!(found(&[7, 7, 7], &[7, 7]), [0, 1]);
    assert_eq!(found(&[1, 2, 1, 2, 1, 3], &[1, 2, 1]), [0, 2]);
    assert_eq!(
        place("a\na\na", "a\na\na", At(Exact, 1, 2)),
        At(Exact, 1, 2)
    );
    let same = "a\n".repeat(12);
    assert_eq!(place(&same, &same, At(Exact, 5, 6)), Lost(Repeated));
}

#[test]
fn result_review_editor_rewrites() {
    // Saving in the document editor turns `*` into `-` and `1)` into `1.`.
    assert_eq!(
        line(
            "说明\n\n* 甲\n* 乙\n\n结尾",
            "说明\n\n- 甲\n- 乙\n\n结尾",
            3
        ),
        Lost(Neighbors)
    );
    assert_eq!(
        line("说明\n\n* 甲\n\n结尾", "说明\n\n- 甲\n\n结尾", 3),
        At(Changed, 3, 3)
    );
    assert_eq!(
        place(
            "说明\n\n1) 甲\n2) 乙\n\n结尾",
            "说明\n\n1. 甲\n2. 乙\n\n结尾",
            At(Exact, 3, 4)
        ),
        At(Changed, 3, 4)
    );
}

#[test]
fn result_review_cuts_from_the_snapshot() {
    let text = normalize("第一行\r第二行\n\n目标段落");
    assert_eq!(
        Text::markdown(&text).cut("", 4, 4).unwrap().quote,
        "目标段落",
        "M3"
    );

    let text = "# 方案\n\n## 甲\n\n一  \n二\n\n三";
    let anchor = Text::markdown(text).cut("", 5, 6).unwrap();
    assert_eq!(
        serde_json::to_value(&anchor).unwrap(),
        serde_json::json!({
            "v": 1, "path": "", "side": "new", "start": 5, "end": 6, "quote": "一\n二",
            "before": ["# 方案", "## 甲"], "after": ["三"], "headings": ["# 方案", "## 甲"],
        })
    );
    let refused = |text: &str, start, end| Text::markdown(text).cut("", start, end).unwrap_err();
    for (start, end) in [(0, 1), (2, 2), (6, 5), (8, 9), (9, 9), (1, u32::MAX)] {
        assert_eq!(refused(text, start, end), Refusal::Range, "{start}-{end}");
    }
    assert_eq!(refused("", 1, 1), Refusal::Range);
    let many = "x\n".repeat(300);
    assert!(Text::markdown(&many).cut("", 1, 200).is_ok());
    assert_eq!(refused(&many, 1, 201), Refusal::Size);
    assert!(Text::markdown(&"x".repeat(8192)).cut("", 1, 1).is_ok());
    assert_eq!(refused(&"x".repeat(8193), 1, 1), Refusal::Size);

    // A neighbour has no size limit of its own; the stored copy does.
    let long = format!("# {0}\n{0}\nX", "长".repeat(100_000));
    let anchor = Text::markdown(&long).cut("", 3, 3).unwrap();
    assert!(serde_json::to_string(&anchor).unwrap().len() < 4096);
}

const PATCH: &str = "diff --git a/a.rs b/a.rs
--- a/a.rs
+++ b/a.rs
@@ -1,4 +1,4 @@ fn a
 one
-two
+TWO
 three
 four
@@ -20,3 +20,5 @@
 p
--- q
+++ q
+new
+more
 r
\\ No newline at end of file
";

#[test]
fn result_review_patches() {
    let side = |side| Text::patch(PATCH, side);
    let anchor = side(Side::New).cut("a.rs", 21, 22).unwrap();
    assert_eq!(
        (anchor.quote.as_str(), anchor.side),
        ("++ q\nnew", Side::New)
    );
    assert_eq!(
        (anchor.before, anchor.after),
        (vec!["p".into()], vec!["more".into(), "r".into()])
    );
    assert!(anchor.headings.is_empty());
    assert_eq!(side(Side::Old).cut("a.rs", 21, 21).unwrap().quote, "-- q");
    for (start, end) in [(4, 5), (4, 20), (5, 5), (19, 20), (25, 25)] {
        assert_eq!(
            side(Side::New).cut("a.rs", start, end),
            Err(Refusal::Range),
            "{start}-{end}"
        );
    }

    let place = |new: &str, side, same_base, at| {
        Comparison::new(
            &Text::patch(PATCH, side),
            &Text::patch(new, side),
            same_base,
        )
        .place(At(Exact, at, at))
    };
    assert_eq!(place(PATCH, Side::New, false, 22), At(Exact, 22, 22));
    let shifted = PATCH.replace("+20,5", "+30,5");
    assert_eq!(place(&shifted, Side::New, false, 22), At(Moved, 32, 32));
    assert_eq!(
        place(&PATCH.replace("+new", "+other"), Side::New, false, 22),
        At(Changed, 22, 22)
    );
    // The edge of a hunk is not the edge of the file.
    assert_eq!(place(PATCH, Side::New, false, 1), Lost(Neighbors));
    assert_eq!(place(PATCH, Side::New, false, 24), Lost(Neighbors));

    // The old side of an unchanged base is frozen: the line number is the position.
    assert_eq!(place(PATCH, Side::Old, true, 1), At(Exact, 1, 1));
    let shifted = PATCH.replace("-20,3", "-40,3");
    assert_eq!(place(&shifted, Side::Old, false, 21), At(Moved, 41, 41));
    // In the same base, equal lines at another number are another place, never the moved one.
    for line in [20, 21] {
        assert_eq!(place(&shifted, Side::Old, true, line), Lost(Outside));
    }
    // What replaced the text must be in the same hunk.
    let split = "@@ -0,0 +20,2 @@\n+p\n+u\n@@ -0,0 +30,3 @@\n+v\n+more\n+r\n";
    assert_eq!(place(split, Side::New, false, 22), Lost(Neighbors));

    for broken in [
        "",
        "@@",
        "@@ -1 +1 @@",
        "@@ -1,9 +1,9 @@\n é",
        "@@ -9,9 +4294967295,9 @@\n+a\n+b\n+c",
        "@@ -5 +5 @@\n+a\n@@ -1 +1 @@\n+b",
    ] {
        assert_eq!(
            place(broken, Side::New, false, 22),
            Lost(Neighbors),
            "{broken}"
        );
    }
}

#[test]
fn result_review_patch_ranges_and_limits() {
    let patch = "@@ -9,4 +9,4 @@\n before\n-old\n+new\n \n after\n";
    let text = Text::patch(patch, Side::New);
    let blank = text.cut("a.rs", 11, 11).unwrap();
    assert_eq!(blank.quote, "");
    assert_eq!(blank.before, ["before", "new"]);
    assert_eq!(blank.after, ["after"]);
    let suppressed = patch.replace("\n \n", "\n\n");
    assert_eq!(
        Text::patch(&suppressed, Side::New).cut("a.rs", 11, 11),
        Ok(blank)
    );
    assert_eq!(text.cut("a.rs", 9, 9).unwrap().before, Vec::<String>::new());
    assert_eq!(
        text.cut("a.rs", 12, 12).unwrap().after,
        Vec::<String>::new()
    );

    let adjacent = format!("{patch}@@ -13 +13 @@\n-old two\n+new two\n");
    let text = Text::patch(&adjacent, Side::New);
    assert_eq!(text.cut("a.rs", 12, 13), Err(Refusal::Range));
    assert!(text.cut("a.rs", 13, 13).unwrap().before.is_empty());

    let added = "@@ -0,0 +1,201 @@\n".to_owned() + &"+x\n".repeat(201);
    let text = Text::patch(&added, Side::New);
    assert!(text.cut("a.rs", 1, 200).is_ok());
    assert_eq!(text.cut("a.rs", 1, 201), Err(Refusal::Size));
    assert_eq!(
        Text::patch(&added, Side::Old).cut("a.rs", 1, 1),
        Err(Refusal::Range)
    );
    for (chars, allowed) in [(4096, true), (4097, false)] {
        let patch = format!("@@ -0,0 +1 @@\n+{}\n", "é".repeat(chars));
        assert_eq!(
            Text::patch(&patch, Side::New).cut("a.rs", 1, 1).is_ok(),
            allowed
        );
    }
}

#[test]
fn result_review_patch_rejects_incomplete_and_overflowing_hunks() {
    for broken in [
        "@@ -1,2 +1,2 @@\n context\n-old\n",
        "@@ -1 +1,2 @@\n-old\n+new\n-old again\n+too late\n",
        "@@ -0 +1 @@\n-old\n+new\n",
        "@@ -1,2 +4294967295,2 @@\n-old\n+new\n context\n",
    ] {
        for side in [Side::Old, Side::New] {
            assert!(
                Text::patch(broken, side).lines.iter().all(Option::is_none),
                "{broken}"
            );
        }
    }
    let old = "@@ -4294967295 +4294967295 @@\n-old\n+new\n";
    assert_eq!(
        Text::patch(old, Side::New)
            .cut("a.rs", u32::MAX, u32::MAX)
            .unwrap()
            .quote,
        "new"
    );
}

/// Every line knows the section it was written in and which field it is, which the text alone
/// does not say. Moved text may be found again; another section's equal text may not.
#[derive(Clone)]
struct Section {
    id: u32,
    title: String,
    fields: Vec<(u32, String)>,
}

fn render(sections: &[Section], gap: &str) -> (String, Vec<Option<(u32, u32)>>) {
    let (mut text, mut owners) = ("# 方案\n".to_owned(), vec![None]);
    for section in sections {
        for (field, line) in [
            (98, format!("## {}", section.title)),
            (99, "### 状态".into()),
        ]
        .iter()
        .chain(&section.fields)
        {
            text += &format!("{line}\n{gap}");
            owners.push(Some((section.id, *field)));
            owners.extend(gap.chars().map(|_| None));
        }
    }
    (text, owners)
}

#[test]
fn result_review_never_lands_on_other_text() {
    let mut rng = StdRng::seed_from_u64(128);
    let mut counts = [0; 4];
    for _ in 0..4000 {
        let gap = if rng.gen_bool(0.5) { "\n" } else { "" };
        let mut next = 0;
        let mut create = |rng: &mut StdRng| {
            next += 1;
            // Now and then a title that is, or was, already in use.
            let name = if rng.gen_bool(0.1) {
                rng.gen_range(1..=next)
            } else {
                next
            };
            let value = match rng.gen_range(0..4) {
                0 => "待定".to_owned(),
                1 => "张三".to_owned(),
                _ => format!("人员{next}"),
            };
            Section {
                id: next,
                title: format!("节{name}"),
                fields: (0..8).map(|n| (n, format!("字段{n}：{value}"))).collect(),
            }
        };
        let mut sections: Vec<_> = (0..3).map(|_| create(&mut rng)).collect();
        let (mut old, mut owners) = render(&sections, gap);
        let written: Vec<_> = (1..)
            .zip(&owners)
            .filter(|(_, owner)| owner.is_some())
            .collect();
        let at = written.choose(&mut rng).unwrap().0;
        let mut position = At(Exact, at, at);
        for _ in 0..3 {
            let before = sections.clone();
            for _ in 0..rng.gen_range(1..4) {
                let which = rng.gen_range(0..sections.len());
                match rng.gen_range(0..8) {
                    0 => {
                        let new = create(&mut rng);
                        sections.insert(which, new)
                    }
                    1 => {
                        let new = create(&mut rng);
                        sections.push(new)
                    }
                    2 if sections.len() > 1 => {
                        sections.remove(which);
                    }
                    3 => sections.shuffle(&mut rng),
                    4 => {
                        let n = rng.gen_range(0..sections[which].fields.len());
                        sections[which].fields.remove(n);
                        if sections[which].fields.is_empty() {
                            sections = before.clone();
                        }
                    }
                    _ => {
                        if let Some((n, line)) = sections[which].fields.choose_mut(&mut rng) {
                            *line = format!(
                                "字段{n}：{}",
                                ["待定", "张三", "李四"][rng.gen_range(0..3)]
                            )
                        }
                    }
                }
            }
            // A deleted section replaced by a new one of the same name is, on paper, the same section.
            if sections.iter().any(|new| {
                before.iter().any(|old| {
                    old.title == new.title
                        && old.id != new.id
                        && !sections.iter().any(|s| s.id == old.id)
                })
            }) {
                sections = before;
            }
            let (new, new_owners) = render(&sections, gap);
            let At(_, old_start, old_end) = position else {
                break;
            };
            let owner = owners[old_start as usize - 1].unwrap();
            position = Comparison::new(&Text::markdown(&old), &Text::markdown(&new), false)
                .place(position);
            match position {
                At(state, start, end) => {
                    counts[state as usize] += 1;
                    let quote = Text::markdown(&new).cut("", start, end).unwrap().quote;
                    let landed = new_owners[start as usize - 1].unwrap();
                    let context =
                        format!("{state:?} {start}-{end} {quote}\n--- old\n{old}\n--- new\n{new}");
                    if state == Changed {
                        // The text differs and says so; it must still be between its neighbours.
                        let above = |owners: &[Option<(u32, u32)>], line: u32| {
                            owners[..line as usize - 1]
                                .iter()
                                .rev()
                                .flatten()
                                .next()
                                .copied()
                        };
                        let below = |owners: &[Option<(u32, u32)>], line: u32| {
                            owners[line as usize..].iter().flatten().next().copied()
                        };
                        assert_eq!(
                            above(&new_owners, start),
                            above(&owners, old_start),
                            "{context}"
                        );
                        assert_eq!(
                            below(&new_owners, end),
                            below(&owners, old_end),
                            "{context}"
                        );
                    } else {
                        assert_eq!(landed, owner, "{context}");
                    }
                }
                Lost(_) => counts[3] += 1,
            }
            (old, owners) = (new, new_owners);
        }
    }
    assert!(
        counts.iter().all(|&n| n > 100),
        "every outcome is exercised: {counts:?}"
    );
}

#[test]
fn result_review_large_hostile_text_is_linear() {
    let n = 1 << 17;
    let long = "x".repeat(n / 2);
    let texts = [
        "\n".repeat(2 * n),
        "a\n".repeat(n),
        format!("b\n{}", "a\n".repeat(n - 1)),
        "# a\n".repeat(n / 2),
        format!("{long}\n{}{long}", "\n".repeat(n)),
        "```\n# a\n".repeat(n / 4),
        "ab\nb\n".repeat(n / 3),
    ];
    let started = std::time::Instant::now();
    for text in &texts {
        let text = Text::markdown(text);
        let comparison = Comparison::new(&text, &text, false);
        for start in [1, 2, 1000, 30_000] {
            let _ = text.cut("", start, start + 199);
            comparison.place(At(Exact, start, start));
            comparison.place(At(Exact, start, start + 199));
        }
    }
    // Well under a second each; quadratic work would take many minutes.
    assert!(started.elapsed().as_secs() < 60, "{:?}", started.elapsed());
}
