package com.androidtools.agent;

import org.junit.Test;

import java.io.ByteArrayInputStream;
import java.io.DataInputStream;
import java.io.IOException;
import java.nio.charset.StandardCharsets;

import static org.junit.Assert.assertArrayEquals;

public final class CloudflareDohTest {
    private static final String OK = "HTTP/1.1 200 OK\r\nContent-Type: application/dns-message\r\n";
    private static final byte[] DNS = "0123456789AB".getBytes(StandardCharsets.US_ASCII);

    @Test public void acceptsContentLength() throws IOException {
        assertArrayEquals(DNS, read(OK + "Content-Length: 12\r\n\r\n0123456789AB"));
    }

    @Test public void acceptsChunked() throws IOException {
        assertArrayEquals(DNS, read(OK + "Transfer-Encoding: chunked\r\n\r\n"
            + "7\r\n0123456\r\n5\r\n789AB\r\n0\r\n\r\n"));
    }

    @Test public void acceptsConnectionCloseDelimiting() throws IOException {
        assertArrayEquals(DNS, read(OK + "\r\n0123456789AB"));
    }

    @Test(expected = IOException.class) public void rejectsHttpError() throws IOException {
        read("HTTP/1.1 407 Not Authorized\r\n\r\n");
    }

    @Test(expected = IOException.class) public void rejectsOversizedBody() throws IOException {
        read(OK + "Content-Length: 65508\r\n\r\n");
    }

    @Test(expected = IOException.class) public void rejectsNonDnsContent() throws IOException {
        read("HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: 12\r\n\r\n0123456789AB");
    }

    private static byte[] read(String wire) throws IOException {
        return CloudflareDoh.readResponse(new DataInputStream(
            new ByteArrayInputStream(wire.getBytes(StandardCharsets.US_ASCII))));
    }
}
