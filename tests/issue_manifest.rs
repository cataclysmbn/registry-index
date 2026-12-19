use registry_index::issue::{IssueManifest, format_yaml, issue_manifest};

fn body(yaml: &str) -> String {
    format!("### Manifest\r\n\r\n```yaml\r\n{yaml}\r\n```\r\n")
}

#[test]
fn extracts_the_issue_form_yaml_and_its_id() {
    assert_eq!(
        issue_manifest(&body("id: demo_mod\nversion: 1.0.0")),
        Ok(IssueManifest {
            id: "demo_mod".into(),
            content: "id: demo_mod\nversion: 1.0.0\n".into()
        })
    );
}

#[test]
fn rejects_ids_that_are_not_safe_filenames() {
    for id in ["../demo", "demo mod", "demo.yaml", ""] {
        assert!(
            issue_manifest(&body(&format!("id: \"{id}\""))).is_err(),
            "{id}"
        );
    }
    assert!(issue_manifest(&body("id: 123")).is_err());
}

#[test]
fn rejects_reserved_template_ids() {
    for id in ["_probe", "_template", "_"] {
        assert!(issue_manifest(&body(&format!("id: {id}"))).is_err(), "{id}");
    }
}

#[test]
fn rejects_bodies_without_a_manifest_block() {
    assert_eq!(
        issue_manifest("### Manifest\n\n_No response_"),
        Err("The issue has no YAML block under `### Manifest`.".into())
    );
    assert!(issue_manifest(&body("id: [")).is_err());
}

#[test]
fn formats_the_manifest_like_deno_fmt() {
    let manifest = issue_manifest(&body(
        "id:   demo\nlist: [a,b]\nmap: {a: 1}\nauthor:\n- A  ",
    ))
    .unwrap();
    assert_eq!(
        manifest.content,
        "id: demo\nlist: [a, b]\nmap: { a: 1 }\nauthor:\n  - A\n"
    );
    let ignored = "# deno-fmt-ignore-file\nid:   demo\n";
    assert_eq!(format_yaml(ignored).as_deref(), Ok(ignored));
}
