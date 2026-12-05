Feature: Uninstalling keeps files another package still records
  labview-package-manager/lvpm#139. OpenG packages all record the palette
  folder file menus/Categories/OpenG/dir.mnu. Removing one of them must not
  take it from the others.

  Background:
    Given two local packages "alpha" and "beta" that both record "menus/Categories/OpenG/dir.mnu"
    And both are installed into the prefix tree "dest"

  Scenario: a shared palette file stays while another package needs it
    When I run "lvpm uninstall alpha --no-project --prefix dest"
    Then "dest" holds "menus/Categories/OpenG/dir.mnu"
    And the install record of "beta" in "dest" lists "menus/Categories/OpenG/dir.mnu"
    And "dest" still holds all of "beta"'s own files

  Scenario: the last package that records a file removes it
    When I run "lvpm uninstall alpha --no-project --prefix dest"
    And I run "lvpm uninstall beta --no-project --prefix dest"
    Then "dest" does not hold "menus/Categories/OpenG/dir.mnu"
    And "dest" holds no files of either package

  Scenario: the removed count is the files the package alone owned
    When I run "lvpm uninstall --all --no-project --prefix dest"
    Then "dest" holds no files of either package
    And the printed file counts are the files each package alone recorded
