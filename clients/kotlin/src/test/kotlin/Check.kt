/** Runs the scenario without Gradle: see ../../../run-check.sh. */
fun main() {
    Scenario.addressesAreTidied()
    Scenario.aPhoneConnectsWaitsSyncsAndWatches()
    println("Kotlin bindings: all checks passed")
}
