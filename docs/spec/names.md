# Store and Blob Names

Each language has one store, an Azure Blob container. Uploaders choose the paths of the files they put in a store, so the paths must be safe to use as blob names, as local file paths when downloaded, and as keys in a manifest.

> [spec:blobby:def:names]
> `blobby-core` defines `StoreName`, the name of one language's store; `BlobPath`, the path of a file within a store; and `NameError`, with the variants `Store` and `BlobPath`.

> [spec:blobby:syn:names.store+1]
> A `StoreName` is 3 to 32 bytes of lowercase ASCII letters, digits, and hyphens. It starts with a letter, does not end with a hyphen, and contains no two hyphens in a row, so every store name is also an Azure container name. `StoreName::parse` MUST reject every other input with `NameError::Store`.

> [spec:blobby:syn:names.blob-path]
> A `BlobPath` is 1 to 64 segments joined by `/`, at most 1,024 bytes in all. Each segment is 1 to 255 bytes, is neither `.` nor `..`, and contains no `/`, `\`, or Unicode control character. The whole path is in Unicode Normalization Form C. `BlobPath::parse` MUST reject every other input with `NameError::BlobPath`, and MUST NOT normalize what it is given.

> [spec:blobby:req:names.local-path]
> `BlobPath::from_local(root, file)` MUST build a blob path from the components of `file` below `root`, each normalized to Unicode Normalization Form C, joined by `/`. It MUST return `NameError::BlobPath` when `file` is not below `root`, when a component is not valid UTF-8, or when the result is not a valid `BlobPath`.
