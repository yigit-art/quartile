# Security

## Reporting a problem

Please do not open a public issue for something that could be used against people. Write to us privately instead: on
GitHub, open the **Security** tab of this repository and choose **Report a vulnerability**. Say which version you use,
and add a small script or file that shows the problem.

Fixes go into the newest version.

## What Quartile protects you from

- **A data file** cannot run anything. A file that is damaged or made to do harm should give an error, and never a
  crash, a wrong result or access to other memory. If you find one that does more, that is a security problem.
- **Texts in a file** stay texts: in reports and notebooks they cannot become part of the page, and in a terminal they
  cannot move the cursor or change its title.
- **Web addresses** that start with `https` are never followed to one that is not secure, and certificates are checked.
- **Databases** are only read. PostgreSQL connections to other computers are encrypted, unless the address says
  otherwise, and a password cannot be in a script.

## What it does not protect you from

**A script** can read every file that you can read, and overwrite every file that you can write. It can also open web
addresses, and a PostgreSQL address in it gets the password in `PGPASSWORD`. So run a script from somebody else only
after reading it, as with any other program. Checking a script opens its files and addresses, too, and so does the VS
Code extension in a folder that you trust. The [playground](https://yigit-art.github.io/quartile/) runs inside the
browser and cannot reach your files.

There is no limit on memory: a very large or strongly compressed file can use all of it. Sorting a large table writes its rows
to a temporary file that only your user can read and that has no name on Linux and macOS.
