Feature: installing lvpm registers the .lvpkg file type
  labview-package-manager/lvpm#83. Both ways of installing lvpm, the MSI and
  scripts/install.ps1, register ".lvpkg" for the user under
  HKCU\Software\Classes: Explorer then shows a package as a "LabVIEW package"
  with lvpm's icon. Name and icon only; there is no open verb.

  The @registry scenarios write the user's registry, so they run only with
  LVPM_TEST_REGISTRY=1. Each saves the user's own .lvpkg and lvpm.lvpkg keys
  first and puts them back afterwards. The @msi ones build and install the
  MSI, so they need the WiX Toolset v3 and run only with LVPM_TEST_MSI=1;
  they install into a scratch folder and refuse to run where an lvpm MSI is
  already installed, which theirs would upgrade away.

  @registry @msi
  Scenario: the MSI registers .lvpkg
    When lvpm is installed from the MSI
    Then HKCU\Software\Classes\.lvpkg names the lvpm.lvpkg type
    And that type is called "LabVIEW package"
    And its DefaultIcon is lvpkg.ico beside lvpm.exe
    And the type has no open verb

  @registry @msi
  Scenario: uninstalling the MSI removes the registration
    Given lvpm was installed from the MSI
    And HKCU\Software\Classes\.lvpkg names the lvpm.lvpkg type
    When it is uninstalled
    Then HKCU\Software\Classes has neither .lvpkg nor lvpm.lvpkg

  # -NoPath: the scenario must not touch the user's PATH.
  @registry
  Scenario: install.ps1 registers .lvpkg
    When I run "install.ps1 -Archive <zip> -Sha256 <hash> -InstallDir <dir> -NoPath"
    Then HKCU\Software\Classes\.lvpkg names the lvpm.lvpkg type
    And that type is called "LabVIEW package"
    And its DefaultIcon is <dir>\lvpkg.ico
    And the type has no open verb
    And Explorer is told the associations changed

  # dist packs the include list beside lvpm.exe, as it does the VIs, which
  # lvpm finds there.
  Scenario: the release's include list names the icon
    When dist-workspace.toml's include list is read
    Then it lists lvpkg.ico

  Scenario: the icon has a small and a large image
    Then lvpkg.ico has a 16 px and a 256 px image
