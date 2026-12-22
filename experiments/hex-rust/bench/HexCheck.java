import org.jkiss.dbeaver.model.impl.data.formatters.BinaryFormatterHex;

/** Encodes one value through the product class, for checks in a child JVM. */
public class HexCheck {
    public static void main(String[] args) {
        System.out.println("HEX=" + BinaryFormatterHex.INSTANCE.toString(new byte[]{0x00, 0x0A, (byte) 0xFF, 0x01}, 1, 2));
    }
}
