Feature: preserve the LabVIEW minimum when importing a VIPM manifest (#144)

  Scenario: import copies a VIPM LabVIEW year as a minimum into a new manifest
    Given a vipm.toml with LabVIEW version "2024"
    When I run "lvpm import vipm.toml"
    Then the command succeeds
    And the imported manifest has LabVIEW minimum ">=2024"

  Scenario: import adds the VIPM LabVIEW minimum to an existing manifest without one
    Given a vipm.toml with LabVIEW version "2024"
    And an existing lvpm.toml without a LabVIEW minimum
    When I run "lvpm import vipm.toml"
    Then the command succeeds
    And the imported manifest has LabVIEW minimum ">=2024"

  Scenario: import adds a project table when the existing manifest has none
    Given a vipm.toml with LabVIEW version "2024"
    And an existing lvpm.toml without a project table
    When I run "lvpm import vipm.toml"
    Then the command succeeds
    And the imported manifest has LabVIEW minimum ">=2024"

  Scenario: import preserves an existing LabVIEW minimum
    Given a vipm.toml with LabVIEW version "2024"
    And an existing lvpm.toml with LabVIEW minimum ">=2025"
    When I run "lvpm import vipm.toml"
    Then the command succeeds
    And the imported manifest has LabVIEW minimum ">=2025"

  Scenario: import does not write an absent VIPM LabVIEW version
    Given a vipm.toml with no LabVIEW version
    When I run "lvpm import vipm.toml"
    Then the command succeeds
    And the imported manifest has no LabVIEW minimum

  Scenario: import does not write an unusable VIPM LabVIEW version
    Given a vipm.toml with invalid LabVIEW version "not-a-year"
    When I run "lvpm import vipm.toml"
    Then the command succeeds
    And the imported manifest has no LabVIEW minimum

  Scenario: a dry run reports the proposed LabVIEW minimum without writing it
    Given a vipm.toml with LabVIEW version "2024"
    When I run "lvpm import vipm.toml --dry-run"
    Then the command succeeds
    And the dry run reports LabVIEW minimum ">=2024"
    And no lvpm.toml was written
