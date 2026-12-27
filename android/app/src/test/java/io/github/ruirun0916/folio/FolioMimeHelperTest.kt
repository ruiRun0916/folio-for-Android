package io.github.ruirun0916.folio

import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test

class FolioMimeHelperTest {

    @Test
    fun singlePdfExtensionMapsToApplicationPdf() {
        val result = FolioMimeHelper.normalizeAcceptTypes(arrayOf(".pdf"))
        assertEquals("application/pdf", result.primaryMimeType)
        assertTrue(result.extraMimeTypes.isEmpty())
    }

    @Test
    fun singlePdfMimePreservesApplicationPdf() {
        val result = FolioMimeHelper.normalizeAcceptTypes(arrayOf("application/pdf"))
        assertEquals("application/pdf", result.primaryMimeType)
        assertTrue(result.extraMimeTypes.isEmpty())
    }

    @Test
    fun imageWildcardPreservesImagePicker() {
        val result = FolioMimeHelper.normalizeAcceptTypes(arrayOf("image/*"))
        assertEquals("image/*", result.primaryMimeType)
        assertTrue(result.extraMimeTypes.isEmpty())
    }

    @Test
    fun imageExtensionsCollapseToImagePicker() {
        val result = FolioMimeHelper.normalizeAcceptTypes(arrayOf(".png,.jpg,.webp"))
        assertEquals("image/*", result.primaryMimeType)
        assertEquals(listOf("image/png", "image/jpeg", "image/webp"), result.extraMimeTypes)
    }

    @Test
    fun epubExtensionFallsBackToWildcardForOemCompatibility() {
        val result = FolioMimeHelper.normalizeAcceptTypes(arrayOf(".epub"))
        assertEquals("*/*", result.primaryMimeType)
        assertTrue(result.extraMimeTypes.isEmpty())
    }

    @Test
    fun markdownExtensionFallsBackToWildcard() {
        val result = FolioMimeHelper.normalizeAcceptTypes(arrayOf(".md"))
        assertEquals("*/*", result.primaryMimeType)
        assertTrue(result.extraMimeTypes.isEmpty())
    }

    @Test
    fun zipExtensionFallsBackToWildcardSoBackupsAreNeverGreyedOut() {
        val result = FolioMimeHelper.normalizeAcceptTypes(arrayOf(".zip"))
        assertEquals("*/*", result.primaryMimeType)
        assertTrue(result.extraMimeTypes.isEmpty())
    }

    @Test
    fun mixedFolioBookAcceptListFallsBackToWildcard() {
        val result = FolioMimeHelper.normalizeAcceptTypes(
            arrayOf(".pdf,.epub,.txt,.md,.tei,.xml,.gz,.json,.zip"),
        )
        assertEquals("*/*", result.primaryMimeType)
        assertTrue(result.extraMimeTypes.isEmpty())
    }

    @Test
    fun emptyOrNullAcceptTypesDefaultToWildcard() {
        assertEquals("*/*", FolioMimeHelper.normalizeAcceptTypes(null).primaryMimeType)
        assertEquals("*/*", FolioMimeHelper.normalizeAcceptTypes(emptyArray()).primaryMimeType)
        assertEquals("*/*", FolioMimeHelper.normalizeAcceptTypes(arrayOf("", "  ")).primaryMimeType)
    }
}
