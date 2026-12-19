Feature: Every dependency group is ordinary
  Every named group, including dev, uses [dependencies.<name>]. Groups have
  the same opt-in selection behavior and there are no dev-specific flags.

  Background:
    Given fixture packages "alpha" 1.0, "beta" 1.0, "caraya" 1.0 requiring "delta" >= 1.0, "delta" 1.0, "ci_tools" 1.0 and 2.0 requiring "alpha" >= 1.0
    And a project with labview "2024" depending on "alpha" "*", with a scratch destination "dest"

  Scenario: default sync leaves every named group out
    Given lvpm.toml has [dependencies.dev] "caraya" "*"
    When I run "lvpm sync --prefix dest"
    Then dest's lvpm-installed packages are exactly alpha

  Scenario: selecting dev includes its dependencies
    Given lvpm.toml has [dependencies.dev] "caraya" "*"
    When I run "lvpm sync --group dev --prefix dest"
    Then dest's lvpm-installed packages are exactly alpha, caraya, delta

  Scenario: selecting another group does not implicitly select dev
    Given lvpm.toml has [dependencies.dev] "caraya" "*"; [dependencies.ci] "ci_tools" "*"
    When I run "lvpm sync --group ci --prefix dest"
    Then dest's lvpm-installed packages are exactly alpha, ci_tools

  Scenario: adding a dev group dependency uses the ordinary group option
    When I run "lvpm install caraya --group dev --prefix dest"
    Then [dependencies.dev] says "caraya" = ">=1.0"

  Scenario: importing VIPM dev dependencies writes the ordinary dev group
    Given that vipm.toml in an empty folder
    When I run "lvpm import vipm.toml"
    Then [dependencies.dev] says "jki_vi_tester" = "3.0.0.1"

  Scenario: legacy [dev-dependencies] is rejected with migration guidance
    Given lvpm.toml contains legacy [dev-dependencies] "caraya" "*"
    When I run "lvpm lock"
    Then the command fails with: [dev-dependencies] is a legacy dev-dependency spelling; use [dependencies.dev]

  Scenario: legacy [dependency-groups] is rejected with migration guidance
    Given lvpm.toml has [dependency-groups] ci = "ci_tools"
    When I run "lvpm lock"
    Then the command fails with: [dependency-groups] is a legacy group spelling; move its entries to [dependencies.ci]

  Scenario: dev is unknown unless it is defined like every other group
    When I run "lvpm sync --group dev --prefix dest"
    Then the command fails saying "unknown group 'dev'; defined groups:"
