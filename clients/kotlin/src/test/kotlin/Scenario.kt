import java.net.URI
import java.net.http.HttpClient
import java.net.http.HttpRequest
import java.net.http.HttpResponse
import java.nio.file.Files
import java.util.concurrent.ConcurrentHashMap
import java.util.concurrent.CopyOnWriteArrayList
import uniffi.homestead_client.*

private fun assertEquals(expected: Any?, actual: Any?) = check(expected == actual) { "expected $expected, got $actual" }
private fun assertTrue(ok: Boolean, why: String = "") = check(ok) { why }
private inline fun <reified T : Throwable> assertFailsWith(block: () -> Unit) {
    try { block() } catch (e: Throwable) { if (e is T) return; throw e }
    error("expected ${T::class.simpleName}")
}

/** Secrets kept in memory, as a Keystore-backed store would keep them. */
class MemoryStore : SecureStore {
    val map = ConcurrentHashMap<String, String>()
    override fun get(key: String): String? = map[key]
    override fun set(key: String, value: String) { map[key] = value }
    override fun remove(key: String) { map.remove(key) }
}

class Heard : ChangeListener {
    val syncs = CopyOnWriteArrayList<SyncReport>()
    val statuses = CopyOnWriteArrayList<Status>()
    override fun onSync(report: SyncReport) { syncs.add(report) }
    override fun onStatus(status: Status) { statuses.add(status) }
}

/** Shared by the JUnit test and `Check.kt`, so it runs without a test framework too. */
object Scenario {
    private val http = HttpClient.newBuilder().followRedirects(HttpClient.Redirect.NEVER).build()

    private fun api(hub: String, token: String, method: String, path: String, body: String? = null): String {
        val req = HttpRequest.newBuilder(URI("$hub/$path"))
            .header("authorization", "Bearer $token").header("content-type", "application/json")
            .method(method, body?.let { HttpRequest.BodyPublishers.ofString(it) } ?: HttpRequest.BodyPublishers.noBody())
            .build()
        val res = http.send(req, HttpResponse.BodyHandlers.ofString())
        check(res.statusCode() < 300) { "$method $path: ${res.statusCode()} ${res.body()}" }
        return res.body()
    }

    private fun field(json: String, name: String): String =
        Regex("\"$name\":\"([^\"]*)\"").find(json)!!.groupValues[1]

    fun addressesAreTidied() {
        assertEquals("https://ellis.example.com", homesteadAddress("ellis.example.com/#/"))
        assertEquals("http://ellis-homestead.local:8787", homesteadAddress("http://ellis-homestead.local:8787/"))
        assertEquals("http://ellis-homestead.local:8787", homesteadAddress("ellis-homestead.local:8787"))
        assertEquals("https://evil.local.attacker.com", homesteadAddress("http://evil.local.attacker.com"))
        assertFailsWith<HomesteadException.Invalid> { homesteadAddress("") }
    }

    fun aPhoneConnectsWaitsSyncsAndWatches() {
        val hub = System.getenv("HOMESTEAD_TEST_HUB") ?: return println("set HOMESTEAD_TEST_HUB to run against a Homestead")
        val admin = System.getenv("HOMESTEAD_TEST_ADMIN")!!
        val member = System.getenv("HOMESTEAD_TEST_MEMBER")!!
        val dir = Files.createTempDirectory("hs-kotlin").toString()
        val secrets = MemoryStore()
        val h = Homestead(
            AppConfig(
                clientId = "",
                clientName = "Chorely (Kotlin)",
                redirectUri = "app.chorely.kt:/oauth",
                scopes = listOf("tasks:write", "blobs:write", "blobs:read"),
                dataDir = dir,
                schemaVersion = 0u,
                collectionsJson = "[]",
            ),
            secrets,
        )
        assertEquals(Status.SignedOut, h.status())

        // Sign in "in the browser" as the member, then come back.
        val url = h.startSignIn(hub)
        val location = http.send(HttpRequest.newBuilder(URI(url)).build(), HttpResponse.BodyHandlers.discarding())
            .headers().firstValue("location").get()
        val id = location.substringAfterLast('/')
        val back = field(api(hub, member, "POST", "v1/oauth-requests/$id:approve", "{}"), "redirect_uri")
        val status = h.finishSignIn(back)
        assertTrue(status is Status.WaitingForAdmin, "$status")
        assertFailsWith<HomesteadException.WaitingForAdmin> { h.sync() }
        val made = h.create("tasks", """{"title": "Feed the cat"}""")
        assertEquals(1u, h.pendingChanges())

        // The admin allows it; the change goes up and the copy comes down.
        val key = field(api(hub, admin, "GET", "v1/app-approvals"), "app_key")
        api(hub, admin, "POST", "v1/app-approvals/$key:approve")
        assertTrue(h.status() is Status.Connected)
        assertEquals("unchanged", h.syncSchema().status)
        val report = h.sync()
        assertEquals(1u, report.sent)
        assertTrue(h.records("tasks").any { it.id == made.id && it.etag.isNotEmpty() })
        assertTrue(secrets.map.containsKey("homestead.session"), "tokens went to the app's secure store")

        // App state & blobs round-trip cleanly.
        val state = h.updateState("""{"sort": "due"}""")
        assertTrue(state.contains("due"), state)
        assertTrue(h.getState().contains("due"))
        val blobBytes = byteArrayOf(1, 2, 3, 4)
        val uploaded = h.uploadBlob(blobBytes, "application/octet-stream")
        assertTrue(h.downloadBlob(uploaded.path).contentEquals(blobBytes))
        h.deleteBlob(uploaded.path)

        // Watching: a change on the Homestead arrives through the listener.
        val heard = Heard()
        val watcher = h.watch(heard)
        Thread.sleep(500)
        api(hub, admin, "POST", "v1/tasks?id=kotlin", """{"title": "From the console"}""")
        var got = false
        repeat(50) {
            if (!got && h.records("tasks").any { it.id == "kotlin" } && heard.syncs.isNotEmpty()) got = true
            if (!got) Thread.sleep(100)
        }
        watcher.stop()
        assertTrue(got, "heard ${heard.syncs}")
        assertTrue(heard.statuses.first() is Status.Connected)

        h.signOut()
        assertEquals(Status.SignedOut, h.status())
    }
}
