//! Subcommands that act on one store, as the stored session.

use std::io::Write;

use blobby_core::{BlobPath, StoreName};
use url::Url;

use crate::{CliError, SignedIn};

/// How `blobby token` prints a read link.
// [spec:blobby:req:cli.token]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, clap::ValueEnum)]
pub enum LinkFormat {
    /// The signed container URL, as azcopy takes it
    #[default]
    Url,
    /// An rclone remote for the container
    Rclone,
    /// An Azure connection string, as DVC's `connection_string` takes it
    ConnectionString,
}

/// `link` in `format`, or `None` for a link that names no container.
// [spec:blobby:req:cli.token]
pub fn format_link(link: &Url, format: LinkFormat) -> Option<String> {
    let container = link.path_segments()?.rfind(|segment| !segment.is_empty())?;
    Some(match format {
        LinkFormat::Url => link.to_string(),
        LinkFormat::Rclone => format!(":azureblob,sas_url='{link}':{container}"),
        LinkFormat::ConnectionString => {
            let mut endpoint = link.clone();
            endpoint.set_query(None);
            endpoint.path_segments_mut().ok()?.pop_if_empty().pop();
            format!(
                "BlobEndpoint={};SharedAccessSignature={}",
                endpoint.as_str().trim_end_matches('/'),
                link.query().unwrap_or_default()
            )
        }
    })
}

/// Prints a read link to `store` on `out`, and when it expires on `notes`.
// [spec:blobby:req:cli.token]
pub async fn token(
    signed_in: &SignedIn,
    store: &StoreName,
    format: LinkFormat,
    out: &mut impl Write,
    notes: &mut impl Write,
) -> Result<(), CliError> {
    let link = signed_in.client.read_link(store).await?;
    let text = format_link(&link.url, format).ok_or(CliError::NoContainer)?;
    writeln!(out, "{text}")?;
    out.flush()?;
    writeln!(
        notes,
        "This link reads {store} until {}. Anyone who has it can read the store until then.",
        link.expires_at
    )?;
    Ok(())
}

/// Deletes `paths` from `store` in order, stopping at the first the server refuses.
// [spec:blobby:req:cli.rm]
pub async fn rm(
    signed_in: &SignedIn,
    store: &StoreName,
    paths: &[BlobPath],
    notes: &mut impl Write,
) -> Result<(), CliError> {
    for path in paths {
        signed_in
            .client
            .delete(store, path)
            .await
            .map_err(|source| CliError::Delete {
                path: path.clone(),
                source,
            })?;
        writeln!(notes, "Deleted {path} from {store}")?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    // [spec:blobby:req:cli.token/test]
    #[test]
    fn links_print_for_azcopy_rclone_and_dvc() {
        let azure = Url::parse(
            "https://acct.blob.core.windows.net/speech-sme?sv=2021-08-06&sp=rl&sig=a%2Bb",
        )
        .unwrap();
        assert_eq!(
            format_link(&azure, LinkFormat::Url).unwrap(),
            azure.as_str()
        );
        assert_eq!(
            format_link(&azure, LinkFormat::Rclone).unwrap(),
            ":azureblob,sas_url='https://acct.blob.core.windows.net/speech-sme?sv=2021-08-06&sp=rl&sig=a%2Bb':speech-sme"
        );
        assert_eq!(
            format_link(&azure, LinkFormat::ConnectionString).unwrap(),
            "BlobEndpoint=https://acct.blob.core.windows.net;SharedAccessSignature=sv=2021-08-06&sp=rl&sig=a%2Bb"
        );

        let azurite =
            Url::parse("http://127.0.0.1:10000/devstoreaccount1/speech-sme?sig=x").unwrap();
        assert_eq!(
            format_link(&azurite, LinkFormat::ConnectionString).unwrap(),
            "BlobEndpoint=http://127.0.0.1:10000/devstoreaccount1;SharedAccessSignature=sig=x"
        );
        assert!(
            format_link(&azurite, LinkFormat::Rclone)
                .unwrap()
                .ends_with("':speech-sme")
        );

        let bare = Url::parse("https://acct.blob.core.windows.net/?sig=x").unwrap();
        assert_eq!(format_link(&bare, LinkFormat::Rclone), None);
    }
}
