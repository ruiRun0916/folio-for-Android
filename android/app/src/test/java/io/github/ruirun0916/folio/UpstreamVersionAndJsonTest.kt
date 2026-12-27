package io.github.ruirun0916.folio

import org.json.JSONArray
import org.json.JSONObject
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class UpstreamVersionAndJsonTest {

    @Test
    fun parsesUpstreamJsonAndComputesVersionCodeAndName() {
        val json = """
            {
              "upstream_repo": "proclus381/folio",
              "upstream_branch": "main",
              "upstream_commit": "2b6d15f090630d1f893fdf5e444942091eadfb9b",
              "upstream_version": "1.0.2",
              "android_revision": 1
            }
        """.trimIndent()

        val meta = UpstreamVersion.parseUpstreamJson(json)
        assertEquals("proclus381/folio", meta.upstreamRepo)
        assertEquals("main", meta.upstreamBranch)
        assertEquals("2b6d15f090630d1f893fdf5e444942091eadfb9b", meta.upstreamCommit)
        assertEquals("1.0.2", meta.versionName)
        assertEquals(1_000_201, meta.versionCode)
    }

    @Test
    fun androidRevisionGreaterThanOneAppendsSuffix() {
        assertEquals("1.0.2-r3", UpstreamVersion.computeVersionName("1.0.2", 3))
        assertEquals(1_000_203, UpstreamVersion.computeVersionCode("1.0.2", 3))
        assertEquals("2.14.9", UpstreamVersion.computeVersionName("2.14.9", 1))
        assertEquals(2_140_901, UpstreamVersion.computeVersionCode("2.14.9", 1))
    }

    @Test
    fun supportsPrereleaseSemver() {
        assertEquals("1.3.0-beta.1", UpstreamVersion.computeVersionName("1.3.0-beta.1", 1))
        assertEquals("1.3.0-beta.1-r2", UpstreamVersion.computeVersionName("1.3.0-beta.1", 2))
        assertEquals(1_030_002, UpstreamVersion.computeVersionCode("1.3.0-beta.1", 2))
    }

    @Test(expected = IllegalArgumentException::class)
    fun rejectsInvalidSemver() {
        UpstreamVersion.computeVersionCode("not-a-version", 1)
    }

    @Test
    fun jsStringLiteralSafelyEscapesQuotesNewlinesAndLineSeparators() {
        val tricky = "Book \"One\"\nLine2\\Path\u2028Sep\u2029End</script>"
        val literal = JsBridgeFormatter.jsStringLiteral(tricky)
        assertTrue(literal.startsWith("\""))
        assertTrue(literal.endsWith("\""))
        assertFalse(literal.contains("\u2028"))
        assertFalse(literal.contains("\u2029"))
        assertTrue(literal.contains("\\u2028"))
        assertTrue(literal.contains("\\u2029"))
        assertTrue(literal.contains("\\n"))
        assertTrue(literal.contains("\\\"One\\\""))
    }

    @Test
    fun buildsTakeFilesAndTakeFolderJsonPayloads() {
        val filesJson = JsBridgeFormatter.buildTakeFilesJson(
            listOf(StagedFileEntry(token = "0123456789abcdef0123456789abcdef", name = "A \"Book\".pdf")),
        )
        val filesArr = JSONArray(filesJson)
        assertEquals(1, filesArr.length())
        val first = filesArr.getJSONObject(0)
        assertEquals(
            "https://appassets.androidplatform.net/.open/0123456789abcdef0123456789abcdef",
            first.getString("url"),
        )
        assertEquals("A \"Book\".pdf", first.getString("name"))

        val folderJson = JsBridgeFormatter.buildTakeFolderJson(
            listOf(
                StagedFileEntry(
                    token = "fedcba9876543210fedcba9876543210",
                    name = "Iliad.epub",
                    relativePath = "Classics/Greek/Iliad.epub",
                ),
            ),
        )
        val folderArr = JSONArray(folderJson)
        val folderItem = folderArr.getJSONObject(0)
        assertEquals("Classics/Greek/Iliad.epub", folderItem.getString("relativePath"))
        assertEquals("Iliad.epub", folderItem.getString("name"))
    }

    @Test
    fun buildsPlatformInfoJson() {
        val raw = JsBridgeFormatter.buildPlatformInfoJson(
            version = "1.0.2",
            abi = "arm64-v8a",
            isLowRam = true,
            insets = InsetsDp(top = 24, bottom = 16, left = 0, right = 0),
        )
        val obj = JSONObject(raw)
        assertEquals("1.0.2", obj.getString("version"))
        assertEquals("arm64-v8a", obj.getString("abi"))
        assertTrue(obj.getBoolean("isLowRam"))
        val insets = obj.getJSONObject("insets")
        assertEquals(24, insets.getInt("top"))
        assertEquals(16, insets.getInt("bottom"))
        assertEquals(0, insets.getInt("left"))
        assertEquals(0, insets.getInt("right"))
    }

    @Test
    fun validatesOriginTokensExternalUrlsAndColors() {
        assertEquals("abc123", FolioOrigin.extractOpenToken("/.open/abc123"))
        assertNull(FolioOrigin.extractOpenToken("/.open/"))
        assertNull(FolioOrigin.extractOpenToken("/.open/../secret"))
        assertNull(FolioOrigin.extractOpenToken("/.open/a/b"))
        assertNull(FolioOrigin.extractOpenToken("/index.html"))

        assertTrue(FolioOrigin.isSafeExternalUrl("https://github.com/ruiRun0916/folio-for-Android"))
        assertTrue(FolioOrigin.isSafeExternalUrl("http://example.com"))
        assertTrue(FolioOrigin.isSafeExternalUrl("mailto:test@example.com"))
        assertFalse(FolioOrigin.isSafeExternalUrl("javascript:alert(1)"))
        assertFalse(FolioOrigin.isSafeExternalUrl("file:///etc/passwd"))
        assertFalse(FolioOrigin.isSafeExternalUrl("content://com.example/secret"))

        assertFalse(FolioColorHelper.isDarkHexColor("#e6e3db"))
        assertTrue(FolioColorHelper.isDarkHexColor("#1a1815"))
        assertTrue(FolioColorHelper.isDarkHexColor("#000"))
        assertFalse(FolioColorHelper.isDarkHexColor("#fff"))
        assertNull(FolioColorHelper.parseHexColorOrNull("not-a-color"))
    }
}
