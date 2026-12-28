# norn-linkage

Deterministic entity matching without floats, I/O or a clock. Ring 0: depends on `norn-canonical` for the profile digest, `serde` and `unicode-normalization`. See the [Rust API](src/lib.rs) and [laws](tests/laws.rs).

## Normalizers

Each returns `None` when the text cannot be a value of that kind or is longer than 4096 bytes, and applying one twice changes nothing.

- Tax ID: ASCII letters and digits in upper case, at least five characters. Other letters are refused, and so is one digit repeated throughout, such as `00000`.
- Email: trimmed ASCII in lower case. `normalize_email_mailbox` also drops a `+tag`.
- Phone: `+` and 8 to 15 digits. `+` and `00` mark an international number and one leading `0` is a trunk prefix. A `(0)` after the country code of an international number is dropped. The caller supplies the default country code. A bare number of more than 10 digits that starts with that code is read as international.
- IBAN: 15 to 34 characters with a valid ISO 13616 mod-97 checksum. Country-specific lengths are not checked.
- Name: NFKD in lower case, without Latin accents, Arabic vowel marks or tatweel, with alef, yeh and teh marbuta forms folded and Arabic digits in ASCII.

## Blocking key

`blocking_key` gives Arabic and Latin spellings of a name one consonant key, for example `mhmd` for محمد and Mohamed. It proposes candidates and does not decide a match: unrelated names can share a key. Vowels, articles, common company words, repeated consonants and a final `h` are dropped. `c` stands for the sound sh and `x` for kh. Text in other scripts keeps its letters.

## Scoring

`MatchProfile::admit` checks a profile, orders its rules and computes its SHA-256 digest. Rule order in the file changes neither the digest nor a score.

`score_pair` compares two records. A field that is absent or `None` on either side is `Missing`. When both sides have a value and at least one does not normalize, the field is `Invalid`. Both score 0. `Missing` is decided first, so passing `None` for a field the caller may not see gives the same result as a field that was never there. The result names fields, outcomes and weights, never values.

Edit distance runs on at most 128 characters per side. Longer text agrees only when it is equal.

## Limits

- A bare phone number of 10 digits or fewer is read as national, even when it starts with a country code. With default `20`, `2031234567` could be an Alexandria number written with its country code, but becomes `+202031234567`. With default `65`, `6591234567` becomes `+656591234567`. Store the `+` or `00` to avoid this.
- The crate cannot tell which fields a caller may see.
