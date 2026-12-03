// Copyright (c) Contributors to the SPK project.
// SPDX-License-Identifier: Apache-2.0
// https://github.com/spkenv/spk

use std::str::FromStr;

use rstest::rstest;

use super::TestStage;

#[rstest]
#[case("source", TestStage::Sources)]
#[case("sources", TestStage::Sources)]
#[case("build", TestStage::Build)]
#[case("install", TestStage::Install)]
fn test_stage_from_str(#[case] input: &str, #[case] expected: TestStage) {
    assert_eq!(TestStage::from_str(input).unwrap(), expected);
}

#[test]
fn test_stage_source_alias_in_recipe_yaml() {
    let stage: TestStage = serde_yaml::from_str("source").unwrap();
    assert_eq!(stage, TestStage::Sources);
    assert_eq!(stage.to_string(), "sources");
}
