Feature: A project's packages go into the LabVIEW installation itself (#57)

  Upstream's e2e suite (e2e/src/local.rs) installs into, relinks in and
  removes from the LabVIEW of NI's image. This changes the installation far
  beyond the guarded fixture, so it runs only where
  LVPM_TEST_DISPOSABLE_LABVIEW=1 says the machine is thrown away afterwards:
  CI's container scripts. One scenario, in the e2e's order, since each step
  works on what the one before it installed.

  @labview @disposable-labview
  Scenario: packages are installed into, relinked in and removed from the LabVIEW installation
    Given a disposable LabVIEW 2026 and a project for it
    And LV_RTE_HEADLESS is set
    And the e2e packages lvpm_linux_test and lvpm_linux_relink_test, and the caller VI in caller/caller.vi
    And lvpm.toml declares "lvpm_linux_test" in [dependencies]
    And an unrelated provider VI in LabVIEW's Framework/Providers folder
    When I run "lvpm install --relink --hooks --no-locked"
    Then the exit code is 0
    And the command's output matches "pre-install ok"
    And the command's output matches "lvpm_linux_test \.\.\. ok"
    And LabVIEW holds "resource/Framework/Providers/lvpm_linux_provider_test.vi"
    And the unrelated provider VI is unchanged
    And LabVIEW holds "vi.lib/lvpm_linux_test/E2E Call VI.vi"
    And the home's Documents holds "lvpm_linux_test/readme.txt"
    And lvpm's store has an install record of "lvpm_linux_test" for LabVIEW 2026
    When I run "lvpm install lvpm_linux_relink_test --relink --no-project"
    Then the exit code is 0
    And LabVIEW holds "vi.lib/lvpm_linux_relink_test/sub/Relink Packages.vi"
    And the relink VI it named lists "sub/Relink Packages.vi" below "vi.lib/lvpm_linux_relink_test"
    When I run "lvpm list"
    Then the exit code is 0
    And stdout lists 2 packages as relinked
    When I run "lvpm run-hooks lvpm_linux_test --labview-version 2026"
    Then the exit code is 0
    When I run "lvpm refresh --labview-version 2026"
    Then the command's output matches "palettes +ok"
    And the command's output matches "menus +ok"
    When I run "lvpm relink --all"
    Then the exit code is 0
    And the unrelated provider VI is unchanged
    When I run "lvpm vi-save <WORK>/caller/caller.vi --labview-version 2026"
    Then the exit code is 0
    When I run "lvpm uninstall --all"
    Then the exit code is 0
    And LabVIEW's vi.lib holds no folder starting "lvpm_"
    And the home's Documents holds no "lvpm_linux_test"
    When I take the unrelated provider VI away again
    Given a fresh LabVIEW 2026 started with "lvpm start --global --labview-version 2026"
    When I run "lvpm vi-run <WORK>/caller/caller.vi --global --labview-version 2026 --timeout 60"
    Then the command's output matches "error 1003"
    When I close LabVIEW 2026
