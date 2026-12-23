import org.jkiss.dbeaver.model.struct.DBSObjectFilter;

import java.util.List;

/** Prints what the real DBSObjectFilter answers: case sensitivity, mask, name, answer. */
public class Record {
    public static void main(String[] args) {
        List<String> masks = List.of(
            "users", "Users", "user%", "USER*", "%ers", "u_ers", "u?ers", "*", "%", "a*b*c", "a%%c", "_", "??",
            "u\\_ers", "u\\_%", "a\\b%", "a\\b", "a\\*c", "x.y%", "x.y", "(a)%", "[a]*", "a+b%", "a|b%", "a{1}%",
            "$x%", "^x%", "a\\", "a\\\\%", "\u00fcser%", "\u00dcSER", "stra\u00dfe", "pg_%", "a b%", "#tmp%");
        List<String> names = List.of(
            "users", "USERS", "Users", "u_ers", "uxers", "user_accounts", "ers", "abc", "aXXbYYc", "ac", "acb", "a", "ab",
            "u_", "a\\b", "a\\bc", "a*c", "abc*", "x.y", "xzy", "x.yz", "(a)b", "[a]", "a+b", "a|b", "a{1}", "$x", "^x",
            "a\\", "a\\\\x", "\u00fcser", "\u00dcSER", "\u00fcser1", "STRASSE", "stra\u00dfe", "STRA\u1e9eE",
            "pg_catalog", "pgxx", "a b", "#tmp1", "");
        for (boolean caseSensitive : new boolean[] {false, true}) {
            for (String mask : masks) {
                DBSObjectFilter filter = new DBSObjectFilter();
                filter.setCaseSensitive(caseSensitive);
                filter.setInclude(List.of(mask));
                for (String name : names) {
                    System.out.println(caseSensitive + "\t" + mask + "\t" + name + "\t" + filter.matches(name));
                }
            }
        }
    }
}
