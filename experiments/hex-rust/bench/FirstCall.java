import org.jkiss.dbeaver.model.impl.data.formatters.BinaryFormatterHex;

import java.nio.file.Files;
import java.nio.file.Path;

/** Prints the time of the first call and the growth of resident memory it causes, in a new JVM. */
public class FirstCall {
    public static void main(String[] args) throws Exception {
        BinaryFormatterHex formatter = BinaryFormatterHex.INSTANCE;
        long before = rss();
        long start = System.nanoTime();
        formatter.toString(new byte[32], 0, 32);
        long time = System.nanoTime() - start;
        System.out.println(time / 1000 + " " + (rss() - before));
    }

    private static long rss() throws Exception {
        String status = Files.readString(Path.of("/proc/self/status"));
        return Long.parseLong(status.replaceAll("(?s).*VmRSS:\\s+(\\d+) kB.*", "$1"));
    }
}
