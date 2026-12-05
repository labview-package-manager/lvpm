Feature: Uninstalling keeps files another package still records
  labview-package-manager/lvpm#139. OpenG packages all record the palette
  folder file menus/Categories/OpenG/dir.mnu. Removing one of them must not
  take it from the others.

  Background:
    Given two local packages "alpha" and "beta" that both record "menus/Categories/OpenG/dir.mnu"
    And both are installed into the prefix tree "dest"

  Scenario: a shared palette file stays while another package needs it
    When I run "lvpm uninstall alpha --no-project --prefix dest"
    Then "dest" does not hold "alpha.mnu"
    And "dest" holds "menus/Categories/OpenG/dir.mnu"
    And the install record of "beta" in "dest" lists "menus/Categories/OpenG/dir.mnu"
    And "dest" holds "beta.mnu"

  Scenario: the last package that records a file removes it
    Given "lvpm uninstall alpha --no-project --prefix dest" has succeeded
    When I run "lvpm uninstall beta --no-project --prefix dest"
    Then "dest" does not hold "menus/Categories/OpenG/dir.mnu"
    And "dest" holds no files of either package

  Scenario: each printed count is the files that package removed
    When I run "lvpm uninstall --all --no-project --prefix dest"
    Then "dest" holds no files of either package
    And the shared file is counted once, for the last package that lists it

  Scenario: a record that cannot be read stops the uninstall
    Given the install record of "beta" in "dest" is unreadable
    When I run "lvpm uninstall alpha --no-project --prefix dest"
    Then the exit code is 1
    And "dest" holds "menus/Categories/OpenG/dir.mnu"
    And "dest" holds "alpha.mnu"
