Feature: Real packages from the public indexes go in and out cleanly (#57)

  Upstream's e2e public suite (e2e/src/public.rs): LUnit and G-Image from
  the public indexes, installed globally with linkfix, then with relink, then
  into a venv both ways, and removed each time without a trace in the
  LabVIEW folder. It reaches the network and changes the installation, so
  it runs only where LVPM_TEST_DISPOSABLE_LABVIEW=1 says the machine is
  thrown away afterwards: CI's container scripts. A plain cargo test never
  runs it. One scenario, in the e2e's order.

  Whether the packages' VIs are broken is not asked: a bad VI in a package
  says nothing about lvpm. G-Image's PostInstall would unzip unprepared
  copies over the linkfixed files; the installs pass no --hooks, so
  headless skips it.

  @labview @disposable-labview
  Scenario: LUnit and G-Image are installed, relinked and removed globally and in a venv, leaving LabVIEW as it was
    Given a disposable LabVIEW 2026 and a project for it asking the public indexes for LUnit and G-Image
    And LV_RTE_HEADLESS is set
    And "lvpm start --global --labview-version 2026" has succeeded
    And LabVIEW 2026 is closed
    And a snapshot of the LabVIEW tree
    When I run "lvpm install --no-locked -v"
    Then the exit code is 0
    And the command's output matches "linkfix: preparing installed files"
    And the command's output matches "LabVIEW relink: skipped"
    And the command's output does not match "linkfix could not complete"
    When I run "lvpm list"
    Then the exit code is 0
    And stdout lists every package lvpm.toml declares
    And the command's output matches "(?m)^(?i:dataflow_g_lib_g_image) [^\n]*hooks skipped: [^)\n]*\bPostInstall\b"
    And every file in lvpm's install records is on disk
    Given LabVIEW 2026 is closed
    When I run "lvpm uninstall --all"
    Then the exit code is 0
    When I close LabVIEW 2026
    Then the LabVIEW tree is as in the snapshot: no file added, gone or changed
    When I run "lvpm install --no-linkfix --no-locked"
    Then the exit code is 0
    When I run "lvpm relink --all"
    Then the exit code is 0
    When I run "lvpm list"
    Then the exit code is 0
    And stdout has no line containing "NOT relinked"
    Given LabVIEW 2026 is closed
    When I run "lvpm uninstall --all"
    Then the exit code is 0
    When I close LabVIEW 2026
    Then the LabVIEW tree is as in the snapshot: no file added, gone or changed
    When I take a snapshot of the LabVIEW tree
    When I run "lvpm venv create"
    Then the exit code is 0
    When I run "lvpm install --no-locked -v"
    Then the exit code is 0
    And the command's output matches "linkfix: preparing installed files"
    And the command's output matches "LabVIEW relink: skipped"
    And the command's output does not match "linkfix could not complete"
    And the LabVIEW tree is as in the snapshot: no file added, gone or changed
    Given LabVIEW 2026 is closed
    When I run "lvpm uninstall --all"
    Then the exit code is 0
    When I close LabVIEW 2026
    When I run "lvpm install --relink --no-locked"
    Then the exit code is 0
    And the command's output matches "linkfix: skipped \(--relink selects LabVIEW instead\)"
    And the command's output does not match "linkfix: preparing"
    When I run "lvpm list"
    Then the exit code is 0
    And the command's output matches " relinked"
    And stdout has no line containing "NOT relinked"
    And the LabVIEW tree is as in the snapshot: no file added, gone or changed
