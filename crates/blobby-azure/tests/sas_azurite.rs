use blobby_azure::{Access, Account, ContainerName, StoreLink};
use jiff::{SignedDuration, Timestamp};
use reqwest::{Client, StatusCode};
use url::Url;

const AZURITE_ACCOUNT: &str = "devstoreaccount1";
const AZURITE_KEY: &str =
    "Eby8vdM02xNOcqFlqUwJPLlmEtlCDXJ1OUzFT50uSRZ6IFsuFq2UVErCz4I6tq/K1SZFPTOtr/KBHBeksoGMGw==";
const VERSION: &str = "2021-08-06";

fn account() -> Account {
    let endpoint = std::env::var("AZURITE_BLOB_URL").expect("AZURITE_BLOB_URL must be set");
    Account::new(
        AZURITE_ACCOUNT,
        AZURITE_KEY,
        Some(Url::parse(&endpoint).unwrap()),
    )
    .unwrap()
}

fn blob_url(link: &StoreLink, path: &str) -> Url {
    let mut url = link.url().clone();
    url.path_segments_mut().unwrap().extend(path.split('/'));
    url
}

fn link(account: &Account, container: &ContainerName, access: Access) -> StoreLink {
    account
        .container_link(
            container,
            access,
            Timestamp::now() + SignedDuration::from_mins(10),
        )
        .unwrap()
}

async fn put(client: &Client, url: Url, body: &'static str) -> StatusCode {
    client
        .put(url)
        .header("x-ms-version", VERSION)
        .header("x-ms-blob-type", "BlockBlob")
        .body(body)
        .send()
        .await
        .unwrap()
        .status()
}

// [spec:blobby:req:storage.sas.signature/test]
// [spec:blobby:req:storage.sas.permissions/test]
// [spec:blobby:req:storage.sas.container-creation/test]
#[tokio::test]
#[ignore = "run with scripts/test_docker.sh"]
async fn azurite_honours_each_link() {
    let account = account();
    let client = Client::new();
    let container =
        ContainerName::parse(&format!("sas-{}", Timestamp::now().as_nanosecond())).unwrap();

    let created = client
        .put(account.container_creation_link(&container))
        .header("x-ms-version", VERSION)
        .header("content-length", "0")
        .send()
        .await
        .unwrap();
    assert_eq!(created.status(), StatusCode::CREATED);

    let read = link(&account, &container, Access::Read);
    let upload = link(&account, &container, Access::Upload);
    let delete = link(&account, &container, Access::Delete);

    assert_eq!(
        put(&client, blob_url(&upload, "takes/first.txt"), "first").await,
        StatusCode::CREATED
    );
    assert_eq!(
        put(&client, blob_url(&upload, "takes/first.txt"), "replaced").await,
        StatusCode::FORBIDDEN,
        "an upload link must not overwrite"
    );
    assert_eq!(
        put(&client, blob_url(&read, "takes/second.txt"), "second").await,
        StatusCode::FORBIDDEN,
        "a read link must not create"
    );

    let fetched = client
        .get(blob_url(&read, "takes/first.txt"))
        .header("x-ms-version", VERSION)
        .send()
        .await
        .unwrap();
    assert_eq!(fetched.status(), StatusCode::OK);
    assert_eq!(fetched.text().await.unwrap(), "first");

    let mut listing = read.url().clone();
    listing
        .query_pairs_mut()
        .append_pair("restype", "container")
        .append_pair("comp", "list");
    let listed = client
        .get(listing)
        .header("x-ms-version", VERSION)
        .send()
        .await
        .unwrap();
    assert_eq!(listed.status(), StatusCode::OK);
    assert!(listed.text().await.unwrap().contains("takes/first.txt"));

    for refused in [&read, &upload] {
        let response = client
            .delete(blob_url(refused, "takes/first.txt"))
            .header("x-ms-version", VERSION)
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::FORBIDDEN);
    }
    let deleted = client
        .delete(blob_url(&delete, "takes/first.txt"))
        .header("x-ms-version", VERSION)
        .send()
        .await
        .unwrap();
    assert_eq!(deleted.status(), StatusCode::ACCEPTED);

    let mut forged = blob_url(&read, "takes/first.txt");
    let pairs: Vec<(String, String)> = forged
        .query_pairs()
        .map(|(key, value)| {
            let value = if key == "sp" {
                "rwdl".to_string()
            } else {
                value.into_owned()
            };
            (key.into_owned(), value)
        })
        .collect();
    forged.query_pairs_mut().clear().extend_pairs(pairs);
    let response = client
        .put(forged)
        .header("x-ms-version", VERSION)
        .header("x-ms-blob-type", "BlockBlob")
        .body("forged")
        .send()
        .await
        .unwrap();
    assert_eq!(
        response.status(),
        StatusCode::FORBIDDEN,
        "a widened link must fail its signature"
    );
}
