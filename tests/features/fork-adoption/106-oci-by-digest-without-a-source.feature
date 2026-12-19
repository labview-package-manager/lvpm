Feature: an OCI package is fetched by its locked digest from the registry its pin names
  The lock keeps the digest and no source. The registry is the one the
  dependency's index = "<source>" pin names in lvpm.toml (ADR 10).

  Background:
    Given a loopback OCI registry
    And a project whose [sources] has team = "oci://<registry>/team"

  Scenario: sync fetches by the locked digest and never resolves a tag
    Given the registry holds "alpha" 1.1.0 under "team"
    And the project is locked with alpha 1.1.0
    And the package cache is empty
    When I run "lvpm sync --locked --prefix dest"
    Then the locked bytes of alpha are installed
    And the lock records alpha with no source and the OCI manifest digest of 1.1.0
    And the registry was asked for the OCI manifest by digest and never by tag "1.1.0"

  Scenario: a locked digest with no pin in the manifest cannot be fetched
    Given the registry holds "alpha" 1.1.0 under "team"
    And the project is locked with alpha 1.1.0
    And the package cache is empty
    When I remove the source pin of "alpha"
    And I run "lvpm sync --frozen --prefix dest"
    Then it fails saying 'alpha 1.1.0: the lock has an OCI digest and lvpm.toml has no index pin for alpha; run lvpm lock'
    And alpha is not installed
