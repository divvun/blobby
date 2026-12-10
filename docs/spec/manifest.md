# Manifests

A manifest pins a dataset: every file in a store, or below a prefix, with its size and BLAKE3 hash. Committed to git next to training code, it records exactly which data a model was trained on, and the CLI can download exactly the files it lists and check each one.

> [spec:blobby:def:manifest]
> `blobby_core::manifest` defines `Blake3Hash`, a 32-byte BLAKE3 digest; `ManifestEntry` (`path`, `size`, `blake3`); `Manifest` (`store`, `entries`); and `ManifestError`.

> [spec:blobby:syn:manifest.hash]
> A `Blake3Hash` is written as 64 lowercase hexadecimal digits. `Blake3Hash::parse` MUST reject every other input, including uppercase digits, with `ManifestError::Hash`. `Blake3Hash::of_reader` MUST compute the unkeyed BLAKE3 hash of everything a reader yields.

> [spec:blobby:syn:manifest.text]
> A manifest's text is a header line `blobby-manifest 1 <store>`, followed by one line per entry: the hash, one space, the size in decimal without leading zeros, one space, and the path. Every line, the last included, ends with a newline. `Manifest::parse` MUST reject any other text with `ManifestError::Syntax`, naming the line.

> [spec:blobby:req:manifest.order]
> `Manifest::new(store, entries)` MUST sort entries by path, comparing bytes, and MUST return `ManifestError::Duplicate` when two entries share a path. `Manifest::parse` MUST return `ManifestError::Syntax` when entries are not in that order or repeat a path, so every manifest has exactly one text, and `to_text` followed by `parse` returns the same manifest.
