//! Writes reach a mapping whose merge source itself merges (#8903).
//!
//! Expected outputs are yq v4.53.3's on the same input and filter.

use crate::run_yq_stdin;

const NEST: &str = "x-base: &base
  image: nginx
  restart: always
x-mid: &mid
  <<: *base
  env: prod
services:
  web:
    <<: *mid
    ports: [80]
  db:
    <<: [*base, *mid]
    image: postgres
";

const CHAIN: &str = "a0: &a0 {i: 1}
a1: &a1 {<<: *a0, i: 2}
a2: {<<: *a1, e: 1}
";

fn check(input: &str, filter: &str, extra: &[&str], want: &str) {
    let (out, code) = run_yq_stdin(filter, input, extra).expect("yq runs");
    assert_eq!(code, 0, "{filter}: {out}");
    assert_eq!(out.trim_end(), want, "{filter}");
}

fn json(filter: &str, want: &str) {
    check(NEST, filter, &["-o=json", "-I=0"], want);
}

#[test]
fn a_new_key_of_a_merging_source_reaches_its_mergers_8903() {
    json(
        ".[\"x-mid\"].new = 1 | .services",
        concat!(
            r#"{"web":{"<<":{"image":"nginx","restart":"always"},"env":"prod","new":1,"ports":[80]},"#,
            r#""db":{"<<":{"image":"nginx","restart":"always"},"env":"prod","new":1,"#,
            r#""restart":"always","image":"postgres"}}"#
        ),
    );
    json(".[\"x-mid\"].new = 1 | .services.web.new", "1");
    check(
        NEST,
        ".[\"x-mid\"].new = 1",
        &[],
        "x-base: &base
  image: nginx
  restart: always
x-mid: &mid
  !!merge <<: *base
  env: prod
  new: 1
services:
  web:
    !!merge <<: *mid
    ports: [80]
  db:
    !!merge <<: [*base, *mid]
    image: postgres",
    );
}

#[test]
fn a_new_key_of_the_inner_source_reaches_a_list_merger_8903() {
    json(
        ".[\"x-base\"].new = 1 | .services.db",
        concat!(
            r#"{"<<":{"image":"nginx","restart":"always","new":1},"env":"prod","#,
            r#""restart":"always","new":1,"image":"postgres"}"#
        ),
    );
}

#[test]
fn deleting_a_sources_own_merge_key_drops_it_from_its_mergers_8903() {
    json(
        "del(.[\"x-mid\"][\"<<\"]) | .services.web",
        r#"{"env":"prod","ports":[80]}"#,
    );
    check(
        NEST,
        "del(.[\"x-mid\"][\"<<\"])",
        &[],
        "x-base: &base
  image: nginx
  restart: always
x-mid: &mid
  env: prod
services:
  web:
    !!merge <<: *mid
    ports: [80]
  db:
    !!merge <<: [*base, *mid]
    image: postgres",
    );
}

#[test]
fn a_merging_source_that_is_replaced_passes_on_its_new_keys_8903() {
    json(
        ".[\"x-mid\"] = {\"z\": 1} | .services.web",
        r#"{"z":1,"ports":[80]}"#,
    );
    check(CHAIN, ".a1 = {\"i\": \"q\", \"w\": 1} | .a2.w", &[], "1");
}
