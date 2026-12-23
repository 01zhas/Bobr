/** Prints the sign of the real ComparableVersion for every pair of versions. */
package org.jkiss.dbeaver.registry.maven.versioning;

public class Record {
    public static void main(String[] args) {
        String[] versions = {
            "1", "1.0", "1.0.0", "1.1", "1.2", "1.10", "01", "1.01", "2", "10", "42.7.4", "42.7.10", "42.2.29.jre7",
            "42.7.4.jre8", "1-1", "1-2", "1.0-1", "1-alpha", "1-a1", "1-alpha-1", "1-b2", "1-beta", "1-m1", "1-milestone",
            "1-rc", "1-rc1", "1-cr1", "1-snapshot", "1-SNAPSHOT", "1-ga", "1-final", "1.ga", "1-sp", "1-sp1", "1-xyz",
            "1-abc", "1.xyz", "1a", "1a1", "1m", "1.0a", "1.0-alpha-10", "1.0-alpha-9", "1..1", "1--1", "1.", "1-",
            "-1", ".1", "", "a", "ga", "23.3.0.23.09", "8.0.33", "3.45.1.0", "12.6.1.jre11", "2.0.0-rc.1",
            "1.0.0.RELEASE", "99999999999999999999", "100000000000000000000", "1-0", "1-0.0-alpha", "1.a1", "7.0.0-M1",
        };
        for (String a : versions) {
            for (String b : versions) {
                int order = Integer.signum(new ComparableVersion(a).compareTo(new ComparableVersion(b)));
                System.out.println(a + "\t" + b + "\t" + order);
            }
        }
    }
}
