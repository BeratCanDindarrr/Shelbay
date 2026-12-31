use serde_json::{Value, json};

fn ident(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

// These are hints while the semantic model is loading, not a type assertion.
fn unity_names(receiver: &str) -> Option<&'static str> {
    Some(match receiver {
        "transform" => {
            "position localPosition rotation localRotation localScale lossyScale eulerAngles localEulerAngles forward right up parent root childCount gameObject name tag GetChild Find SetParent SetPositionAndRotation GetComponent GetComponentInChildren GetComponentInParent Translate Rotate LookAt TransformPoint InverseTransformPoint"
        }
        "gameObject" => {
            "transform activeSelf activeInHierarchy name tag layer scene SetActive AddComponent GetComponent GetComponentInParent GetComponentInChildren GetComponents TryGetComponent CompareTag"
        }
        "position" | "localPosition" | "localScale" | "forward" | "right" | "up"
        | "eulerAngles" => "x y z magnitude sqrMagnitude normalized Normalize Set",
        "Vector3" => {
            "zero one up down left right forward back Lerp MoveTowards Distance Dot Cross Angle Scale SmoothDamp"
        }
        "Time" => {
            "deltaTime fixedDeltaTime unscaledDeltaTime time timeScale frameCount realtimeSinceStartup"
        }
        "Debug" => "Log LogWarning LogError LogException DrawRay DrawLine Assert",
        "Mathf" => {
            "Abs Clamp Clamp01 Lerp Min Max RoundToInt FloorToInt CeilToInt MoveTowards Sin Cos Sqrt PI"
        }
        _ => return None,
    })
}

fn last_word(s: &str) -> &str {
    &s[s.trim_end_matches(ident).len()..]
}

pub fn type_context(before: &str) -> bool {
    (before.ends_with(' ') && last_word(before.trim_end()) == "new")
        || before.strip_suffix('<').is_some_and(|s| {
            matches!(
                last_word(s.trim_end()),
                "GetComponent"
                    | "GetComponents"
                    | "TryGetComponent"
                    | "AddComponent"
                    | "GetComponentInChildren"
                    | "GetComponentsInChildren"
                    | "GetComponentInParent"
                    | "GetComponentsInParent"
            )
        })
}

pub fn immediate(code: &str, caret: usize, unity: bool, prior: &Value) -> Option<Value> {
    let left = code.get(..caret)?;
    let before = left.trim_end_matches(ident);
    let type_slot = type_context(before);
    let ctor = type_slot && before.ends_with(' ');
    let expr = before
        .strip_suffix('.')
        .unwrap_or("")
        .trim_end_matches('?')
        .trim_end();
    let receiver = &expr[expr.trim_end_matches(ident).len()..];
    let prefix = &left[before.len()..];
    let names = if !unity {
        None
    } else if ctor {
        Some(
            "Vector3 Vector2 Vector4 Vector3Int Vector2Int Quaternion Color Color32 Rect Bounds GameObject Ray RaycastHit Matrix4x4 Plane Pose LayerMask AnimationCurve Material Mesh Texture2D WaitForSeconds WaitForSecondsRealtime",
        )
    } else if type_slot {
        Some(
            "Rigidbody Rigidbody2D Transform RectTransform Camera Animator AudioSource Collider Collider2D BoxCollider BoxCollider2D MeshRenderer SpriteRenderer Canvas CharacterController",
        )
    } else {
        unity_names(receiver)
    };
    if names.is_none() && !prior["items"].is_array() {
        return None;
    }
    if crate::typing::context(left) != 0 {
        return None;
    }
    let start = before.encode_utf16().count();
    let tail = &code[caret..];
    let end = start
        + prefix.encode_utf16().count()
        + tail[..tail.len() - tail.trim_start_matches(ident).len()]
            .encode_utf16()
            .count();
    let mut items = Vec::new();
    let mut details = Vec::new();
    let matches = |word: &str| {
        word.get(..prefix.len())
            .is_some_and(|s| s.eq_ignore_ascii_case(prefix))
            && (word != prefix || ctor)
    };
    let mut snippets = json!({});
    if prior["start"].as_u64() == Some(start as u64)
        && let Some(rows) = prior["items"].as_array()
    {
        for (i, row) in rows.iter().enumerate() {
            if let Some(word) = row.as_str().filter(|v| matches(v)) {
                if let Some(template) = prior["snippets"][word].as_str() {
                    snippets[word] = json!(template);
                }
                items.push(word.to_owned());
                details.push(prior["details"][i].as_str().unwrap_or("").to_owned());
            }
        }
    }
    if items.is_empty() {
        let target = before
            .trim_end()
            .strip_suffix("new")
            .and_then(|s| s.trim_end().strip_suffix('='))
            .map(|s| last_word(s.trim_end()));
        let preferred = match target {
            Some("rotation" | "localRotation") => "Quaternion",
            Some("anchoredPosition" | "sizeDelta") => "Vector2",
            Some("color") => "Color",
            _ => "Vector3",
        };
        for word in names?.split_whitespace() {
            if matches(word) {
                items.push(word.to_owned());
                details.push(format!(
                    "Unity ipucu · {}",
                    if type_slot { "UnityEngine" } else { receiver }
                ));
                if type_slot {
                    let ns = if code.contains("using UnityEngine;") {
                        ""
                    } else {
                        "UnityEngine."
                    };
                    let args = if ctor
                        && !tail
                            .trim_start_matches(ident)
                            .trim_start()
                            .starts_with(['(', '[', '{'])
                    {
                        "($0)"
                    } else {
                        ""
                    };
                    snippets[word] = json!(format!("{ns}{word}{args}"));
                }
            }
        }
        if ctor && let Some(i) = items.iter().position(|w| w == preferred) {
            items.swap(0, i);
        }
    }
    (!items.is_empty()).then(
        || json!({"start":start,"end":end,"items":items,"details":details,"snippets":snippets}),
    )
}

#[test]
fn local_suggestions_are_scoped() {
    let suggestions = |text: &str| immediate(text, text.len(), true, &Value::Null);
    let v = suggestions("using UnityEngine; transform.position = new vector3").unwrap();
    assert_eq!(v["items"][0], "Vector3");
    assert_eq!(v["snippets"]["Vector3"], "Vector3($0)");
    assert_eq!(
        suggestions("transform.rotation = new ").unwrap()["items"][0],
        "Quaternion"
    );
    assert_eq!(
        suggestions("GetComponent<rig").unwrap()["items"][0],
        "Rigidbody"
    );
    assert!(suggestions("// new vec").is_none());
    assert!(suggestions("renew vec").is_none());
    let r = suggestions("😀 transform.po").unwrap();
    assert_eq!(r["items"], json!(["position"]));
    assert_eq!(r["start"], 13);
    assert_eq!(r["end"], 15);
    for s in [
        "// transform.po",
        "\"transform.po",
        "mytransform.po",
        "transform.position",
        "/* transform.po",
    ] {
        assert!(suggestions(s).is_none(), "{s}");
    }
    assert!(immediate("transform.po", 12, false, &Value::Null).is_none());
    let mid = immediate("transform.position", 12, true, &Value::Null).unwrap();
    assert_eq!(mid["end"], 18);
    let r = immediate(
        "ship.sp",
        7,
        false,
        &json!({"start":5,"items":["Speed","Size"],"details":["float","int"]}),
    )
    .unwrap();
    assert_eq!(r["items"], json!(["Speed"]));
    assert_eq!(r["details"], json!(["float"]));
    assert!(suggestions("transform.position.x").is_none());
    for (expr, word) in [
        ("transform?.po", "position"),
        ("transform.localP", "localPosition"),
        ("gameObject.GetC", "GetComponent"),
        ("Debug.Lo", "Log"),
        ("Time.del", "deltaTime"),
        ("Vector3.ze", "zero"),
    ] {
        assert_eq!(suggestions(expr).unwrap()["items"][0], word);
    }
    assert_eq!(suggestions("transform.position.").unwrap()["items"][0], "x");
}
