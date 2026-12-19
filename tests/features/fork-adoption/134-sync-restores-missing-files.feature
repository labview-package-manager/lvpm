Feature: sync restores a package whose files are missing
  labview-package-manager/lvpm#134. lvpm launch refuses a folder with a
  recorded file gone and says to run lvpm sync, so sync has to put it back.

  Background:
    Given fixture packages "alpha" 1.0, "alpha" 2.0, "extra" 1.0 and "zeta" 1.0
    And a project whose lvpm.toml says labview = ">=2026"
    And the project depends on "alpha" ">=1.0"
    And an empty dest

  Scenario: a file gone from an installed package is restored
    Given dest is synced
    And one of alpha's files in dest is deleted
    When I run "lvpm sync --prefix dest"
    Then the command succeeds and dest's lvpm-installed packages are exactly "alpha" 2.0
    And the output says "replace alpha 2.0 -> 2.0"
    And all of alpha's files exist in dest
