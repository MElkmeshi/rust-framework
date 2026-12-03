use laravel::Application;
use laravel::config::Env;
use laravel::http::Json;
use laravel::http::client::Attachment;
use laravel::routing::Router;
use laravel::testing::MakesHttpRequests;
use laravel::validation::{Number, Rule, Rules, Valid, Validate};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::support::Invalid;

fn bound(text: &str) -> Number {
    text.parse::<i64>()
        .map_or_else(|_| text.parse::<f64>().unwrap().into(), Number::from)
}

#[tokio::test]
async fn size_rules_measure_untyped_values_and_word_messages_as_classic_does() {
    let fixtures: Vec<Value> = serde_json::from_str(include_str!("fixtures/validation-sizes.json")).unwrap();
    let mut failures = Vec::new();
    for fixture in fixtures {
        let args: Vec<&str> = fixture["args"]
            .as_array()
            .unwrap()
            .iter()
            .map(|arg| arg.as_str().unwrap())
            .collect();
        let mut field_rules: Vec<Rule> = fixture["extra"]
            .as_array()
            .unwrap()
            .iter()
            .map(|extra| match extra.as_str().unwrap() {
                "list" => Rule::list(),
                "decimal:0,2" => Rule::decimal_between(0, 2),
                other => unreachable!("{other}"),
            })
            .collect();
        field_rules.push(match fixture["rule"].as_str().unwrap() {
            "min" => Rule::min(bound(args[0])),
            "max" => Rule::max(bound(args[0])),
            "size" => Rule::size(bound(args[0])),
            "between" => Rule::size_between(bound(args[0]), bound(args[1])),
            other => unreachable!("{other}"),
        });
        let mut rules = Rules::new().field("test_value", field_rules);
        if fixture["nullable"] == true {
            rules = rules.nullable("test_value");
        }
        let actual = match rules.validate(fixture["input"].as_object().unwrap()).await {
            Ok(()) => json!({}),
            Err(error) => serde_json::to_value(error.invalid().errors()).unwrap(),
        };
        if actual != fixture["errors"] {
            failures.push(format!("{}: {actual} != {}", fixture["name"], fixture["errors"]));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[derive(Debug, Deserialize, Serialize, Validate)]
#[validate(anyone)]
struct Listing {
    #[validate(min(3))]
    code: Option<Value>,
    #[validate(max(2))]
    tags: Option<Value>,
    #[validate(list, max(2))]
    photos: Option<Value>,
    #[validate(size_between(2, 3))]
    keywords: Option<Vec<String>>,
    #[validate(min(18))]
    age: Option<u32>,
    #[validate(size(4))]
    pin: Option<String>,
    #[validate(decimal(0, 2), max(9.99))]
    price: Option<Value>,
}

fn app() -> Application {
    Application::configure()
        .replace_env(Env::default())
        .with_routing(|routing, _| {
            routing.api(|route: &mut Router| {
                route.post("/listings", |Valid(input): Valid<Listing>| async { Json(input) });
                route.post("/attachments", |Valid(_): Valid<Attachments>| async { "ok" });
            });
        })
        .create()
}

#[tokio::test]
async fn derived_size_rules_measure_typed_fields_by_their_type_and_untyped_fields_as_classic_does() {
    let app = app();
    let response = app
        .post("/api/listings")
        .json(json!({
            "code": 12,
            "tags": ["a", "b", "c"],
            "photos": ["a", "b", "c"],
            "keywords": ["a"],
            "age": 17,
            "pin": "123",
            "price": "10.00"
        }))
        .await;
    response.assert_status(422);
    assert_eq!(
        response.json()["errors"],
        json!({
            "code": ["The code field must be at least 3 characters."],
            "tags": ["The tags field must not be greater than 2 characters."],
            "photos": ["The photos field must not have more than 2 items."],
            "keywords": ["The keywords field must have between 2 and 3 items."],
            "age": ["The age field must be at least 18."],
            "pin": ["The pin field must be 4 characters."],
            "price": ["The price field must not be greater than 9.99."]
        })
    );

    let input = json!({
        "code": "abc",
        "tags": {"a": 1},
        "photos": ["a"],
        "keywords": ["a", "b", "c"],
        "age": 18,
        "pin": "1234",
        "price": 9.99
    });
    let response = app.post("/api/listings").json(&input).await;
    response.assert_ok();
    assert_eq!(response.json(), input);

    let response = app
        .post("/api/listings")
        .form([("code", "ab"), ("age", "18"), ("pin", "12345"), ("price", "10")])
        .await;
    response.assert_status(422);
    assert_eq!(
        response.json()["errors"],
        json!({
            "code": ["The code field must be at least 3 characters."],
            "pin": ["The pin field must be 4 characters."],
            "price": ["The price field must not be greater than 9.99."]
        })
    );
}

#[derive(Deserialize, Validate)]
#[validate(anyone)]
struct Attachments {
    #[validate(max(1))]
    document: Option<laravel::http::UploadedFile>,
    #[validate(min(2), max(3))]
    photos: Option<Vec<laravel::http::UploadedFile>>,
}

#[tokio::test]
async fn size_rules_measure_a_file_in_kilobytes_and_a_list_of_files_in_items() {
    let app = app();
    app.post("/api/attachments")
        .attach("document", Attachment::from_data(vec![b'a'; 1024], "one.txt"))
        .await
        .assert_ok();
    let response = app
        .post("/api/attachments")
        .attach("document", Attachment::from_data(vec![b'a'; 1025], "large.txt"))
        .attach("photos[]", Attachment::from_data(vec![b'a'; 10], "one.txt"))
        .await;
    response.assert_status(422);
    assert_eq!(
        response.json()["errors"],
        json!({
            "document": ["The document field must not be greater than 1 kilobytes."],
            "photos": ["The photos field must have at least 2 items."]
        })
    );
}

#[tokio::test]
async fn size_rules_compare_large_and_fractional_bounds_exactly() {
    let rules = Rules::new()
        .field("serial", [Rule::decimal_between(0, 0), Rule::min(9007199254740993_u64)])
        .field("rating", [Rule::max(2.5)]);
    let input = serde_json::from_value(json!({"serial": 9007199254740992_u64, "rating": "abc"})).unwrap();
    let errors = rules.validate(&input).await.unwrap_err().invalid().errors().clone();
    assert_eq!(
        serde_json::to_value(errors).unwrap(),
        json!({
            "serial": ["The serial field must be at least 9007199254740993."],
            "rating": ["The rating field must not be greater than 2.5 characters."]
        })
    );
}
